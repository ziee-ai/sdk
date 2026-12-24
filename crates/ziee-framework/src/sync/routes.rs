//! Mountable realtime-sync SSE subscribe route (chunk sdk-surfaces).
//!
//! Moved from ziee's `modules::sync::handlers`: the per-user
//! `GET /api/sync/subscribe` Server-Sent-Events handler — the
//! `tokio::select!` over {channel recv, periodic re-check, JWT-`exp` deadline}
//! that is the genuinely app-agnostic half of the subscribe endpoint. It is
//! generic over
//! - an app [`IdentityResolver`] (`R`) — the pluggable auth mechanism (subscribe
//!   gate + the access token's `exp`), and
//! - an app [`SyncSurface`] (`S`) — the concrete, schema-bearing wire/entity
//!   surface. `SyncSurface` is the seam replacing the handler's direct references
//!   to ziee's `SyncConnPrincipal`, its singleton `registry()`, its
//!   `SyncSseEvent` handshake, and its `Repos`-backed periodic re-check. The
//!   framework never names any of those concrete types: the wire enum
//!   (`SyncSseEvent`, in the OpenAPI/`types.ts` surface) stays concrete in the
//!   app and is surfaced here only as the opaque `S::Wire` schema type for the
//!   200 response.
//!
//! An app mounts it with `sync_routes::<AppResolver, AppSurface>()` — ziee wires
//! `sync_routes::<ZieeIdentityResolver, SyncEntity>()` — and gets the SSE
//! subscribe endpoint (path/response/re-check/deadline) byte-identical to the
//! former handler.

use std::marker::PhantomData;
use std::sync::Arc;
use std::time::Duration;

use aide::axum::{ApiRouter, routing::get_with};
use aide::transform::TransformOperation;
use axum::{
    Json,
    extract::FromRequestParts,
    http::{StatusCode, request::Parts},
    response::sse::{Event, KeepAlive, Sse},
};
use futures_util::stream::Stream;
use schemars::JsonSchema;
use serde::Serialize;
use uuid::Uuid;

use ziee_core::ApiResult;
use ziee_identity::{PermissionList, Principal};

use crate::permissions::{IdentityResolver, RequirePermissions, with_permission};

use super::registry::{ClientConn, SyncRegistry, SYNC_CHANNEL_CAPACITY};

/// Re-resolve `is_active` + group permissions this often while a stream
/// is open, so a deactivation / permission change is picked up within the
/// window (bounded staleness) without a per-event DB hit.
const RECHECK_INTERVAL: Duration = Duration::from_secs(60);

/// How many re-checks in a row may fail transiently before the stream closes.
///
/// A failed re-check says nothing about the account, so an open stream whose
/// re-checks keep failing would stay open for an account that was deactivated
/// meanwhile, until the access token expires. Closing it costs a valid client
/// one reconnect, which goes through the full subscribe gate.
const MAX_CONSECUTIVE_TRANSIENT_RECHECKS: u32 = 3;

/// Resolve the re-check interval. A debug-only env override
/// (`SYNC_RECHECK_TICK_MS`, compiled out of release builds via
/// `cfg!(debug_assertions)` — same testability-seam pattern as
/// `LLM_RUNTIME_REAPER_TICK_MS`) lets the mid-stream deactivation /
/// permission-revocation integration test observe the teardown in
/// milliseconds instead of the 60s production cadence. Ignored in release.
fn recheck_interval() -> Duration {
    #[cfg(debug_assertions)]
    if let Ok(ms) = std::env::var("SYNC_RECHECK_TICK_MS") {
        if let Ok(n) = ms.parse::<u64>() {
            if n > 0 {
                return Duration::from_millis(n);
            }
        }
    }
    RECHECK_INTERVAL
}

/// The outcome of an app's periodic connection re-check ([`SyncSurface::recheck`]).
/// Mirrors the three arms of the former inline re-check in ziee's handler.
pub enum RecheckOutcome<P> {
    /// Still valid: refresh the connection's cached permission snapshot.
    Refresh(P),
    /// Account deactivated / removed, or lost the baseline subscribe
    /// permission → tear the stream down.
    TearDown,
    /// Transient (DB) error → keep the stream and retry on the next tick; after
    /// [`MAX_CONSECUTIVE_TRANSIENT_RECHECKS`] of them in a row the stream closes.
    Transient,
}

/// The app's concrete realtime-sync surface: everything the mountable subscribe
/// handler needs that the framework will not name — the per-connection principal
/// snapshot, the process-wide registry singleton, the SSE wire schema, the
/// baseline subscribe permission, the handshake event, and the periodic
/// re-check. ziee implements this on its `SyncEntity`.
#[async_trait::async_trait]
pub trait SyncSurface: Send + Sync + 'static {
    /// The per-connection permission snapshot registered in the pool
    /// (ziee: `SyncConnPrincipal { user, groups }`).
    type Principal: Principal + Send + Sync + 'static;

    /// The SSE wire enum — the 200 response schema AND the handshake payload's
    /// carrier (ziee: `SyncSseEvent`, which keeps its `JsonSchema` derive so the
    /// OpenAPI/`types.ts` surface is byte-unchanged).
    type Wire: JsonSchema + Serialize + Send + Sync + 'static;

    /// The baseline permission gating both subscribe (the `RequirePermissions`
    /// extractor) and the periodic re-check (ziee: `(ProfileRead,)` → `profile::read`).
    type BaselinePerms: PermissionList;

    /// The process-wide registry singleton keyed to this surface's principal.
    fn registry() -> &'static SyncRegistry<Self::Principal>;

    /// The user id a principal snapshot belongs to (used as the registry key).
    fn principal_user_id(principal: &Self::Principal) -> Uuid;

    /// Build the handshake SSE event handed to the client on connect, carrying
    /// its `conn_id` to echo back for self-echo suppression (ziee:
    /// `SyncSseEvent::Connected(SyncConnectedData { connection_id })`).
    fn connected_signal(conn_id: Uuid) -> Event;

    /// Re-resolve the connection's identity by user id: reload the active user +
    /// groups, re-check the baseline permission AND the access-token revocation
    /// epoch, and produce a refreshed principal — or a teardown/transient
    /// signal. Byte-equivalent to the former inline re-check (`Repos.user.
    /// get_by_id` → is_active → admin-empty groups → baseline
    /// `check_permission_union`), plus the epoch gate.
    ///
    /// `token_ver` is the epoch snapshot the connection's access token carried at
    /// subscribe time ([`IdentityResolver::access_token_ver`]); the impl compares
    /// it against the live epoch and tears down on a mismatch, so a logout ends
    /// an already-open stream instead of letting it live to the token's `exp`.
    /// `None` → no epoch gate (a pre-epoch token / an app that doesn't implement
    /// the seam).
    ///
    /// `session_id` is the session the token names, captured at subscribe time
    /// ([`IdentityResolver::access_token_session_id`]). This re-check is the
    /// THIRD epoch reader beside the two request gates, and for a token that
    /// names its session it must read the epoch where they do — the SESSION
    /// ROW (absent / ended / epoch mismatch → [`RecheckOutcome::TearDown`]), so
    /// a session ended or re-epoched alone closes its open streams within one
    /// tick while the user's other sessions keep theirs. A DB error on that
    /// read is [`RecheckOutcome::Transient`], never a teardown. `None` (a
    /// session-less token, or an app that doesn't implement the seam) → the
    /// impl's prior session-less gate (e.g. the per-user epoch), unchanged.
    async fn recheck(
        user_id: Uuid,
        session_id: Option<Uuid>,
        token_ver: Option<i32>,
    ) -> RecheckOutcome<Self::Principal>;
}

/// Extractor yielding the access token's unix `exp` (bounding the SSE stream
/// deadline), its revocation epoch `ver` AND its session id `sid` (the periodic
/// re-check's logout gate), or `None` for each absent value. Pulls the
/// app-installed [`IdentityResolver`] out of the request extensions and
/// delegates to [`IdentityResolver::access_token_exp`] /
/// [`IdentityResolver::access_token_ver`] /
/// [`IdentityResolver::access_token_session_id`]; a missing resolver →
/// `(None, None, None)` (the stream falls back to the far-future deadline with
/// no epoch gate, never a hard rejection).
struct AccessTokenBounds<R>(Option<i64>, Option<i32>, Option<Uuid>, PhantomData<R>);

/// Contributes nothing to the OpenAPI operation (it reads the `Authorization`
/// header the auth extractor already documents), so its `OperationInput` is the
/// empty default — keeping the generated `Sync.subscribe` operation byte-identical.
impl<R> aide::OperationInput for AccessTokenBounds<R> {}

impl<R: IdentityResolver> FromRequestParts<()> for AccessTokenBounds<R> {
    type Rejection = std::convert::Infallible;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &(),
    ) -> impl std::future::Future<Output = Result<Self, Self::Rejection>> + Send {
        async move {
            let resolver = parts.extensions.get::<Arc<R>>().cloned();
            let exp = resolver.as_ref().and_then(|r| r.access_token_exp(parts));
            let ver = resolver.as_ref().and_then(|r| r.access_token_ver(parts));
            let sid = resolver
                .as_ref()
                .and_then(|r| r.access_token_session_id(parts));
            Ok(Self(exp, ver, sid, PhantomData))
        }
    }
}

/// `GET /api/sync/subscribe` — per-user realtime change stream, generic over the
/// app's resolver `R` and sync surface `S`.
async fn subscribe_sync<R, S>(
    auth: RequirePermissions<R, S::BaselinePerms>,
    bounds: AccessTokenBounds<R>,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, axum::Error>>>>
where
    R: IdentityResolver,
    S: SyncSurface,
    S::Principal: From<(R::User, Vec<R::Group>)>,
{
    // Bound the stream by the access token's expiry: when it lapses the
    // client reconnects with a fresh token, which re-runs the auth
    // extractor (re-checking is_active + permissions from scratch).
    let exp_unix = bounds.0;
    // The token's revocation epoch, carried into the periodic re-check so a
    // logout (which bumps the live epoch) ends this already-open stream instead
    // of letting it live to `exp`.
    let token_ver = bounds.1;
    // The session the token names: the re-check reads THAT session's epoch, so
    // ending or re-epoching one session closes its streams without touching
    // the user's other sessions.
    let session_id = bounds.2;

    let conn_id = Uuid::new_v4();
    let (tx, mut rx) =
        tokio::sync::mpsc::channel::<Result<Event, axum::Error>>(SYNC_CHANNEL_CAPACITY);

    let principal: S::Principal = (auth.user, auth.groups).into();
    let user_id = S::principal_user_id(&principal);

    S::registry()
        .register(
            conn_id,
            ClientConn {
                user_id,
                principal,
                sender: tx.clone(),
            },
        )
        .map_err(|e| e.to_api_error())?;

    // The slot is now OWNED by this guard — constructed here, eagerly, the
    // instant registration succeeds (and only on success: on the 429 path
    // nothing was inserted, so nothing may claim ownership). It is moved into
    // the stream below.
    //
    // It CANNOT be declared inside the `stream!` body: that body is a generator
    // that does not run until the stream's FIRST poll, so a client that goes
    // away before the response body is ever polled would leave a registration
    // whose guard was never constructed — the slot would be held for the life
    // of the process. Captured by the `async move` generator instead, the guard
    // lives in the future's state and is dropped when the future is dropped,
    // polled or not.
    let guard = ConnGuard::<S>(conn_id, PhantomData);

    // Handshake: hand the client its connection id for echo suppression.
    let _ = tx.try_send(Ok(S::connected_signal(conn_id)));

    // Deadline = token exp (fallback far future if somehow absent).
    let secs_remaining = exp_unix
        .map(|exp| (exp - chrono::Utc::now().timestamp()).max(0) as u64)
        .unwrap_or(24 * 60 * 60);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs_remaining);

    let stream = async_stream::stream! {
        // Unregister on ANY stream termination — client disconnect, exp,
        // or deactivation. Drop runs even when the client vanishes
        // mid-await (axum drops the stream future on disconnect) AND when
        // the stream is dropped before it is ever polled, because the guard
        // was constructed at registration and is merely MOVED in here.
        let _guard = guard;

        let mut recheck =
            tokio::time::interval_at(tokio::time::Instant::now() + recheck_interval(), recheck_interval());
        // After a stall, don't fire missed ticks back-to-back (each does DB work).
        recheck.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let sleep = tokio::time::sleep_until(deadline);
        tokio::pin!(sleep);
        let mut transient_in_a_row = 0u32;

        loop {
            tokio::select! {
                maybe = rx.recv() => {
                    match maybe {
                        Some(ev) => yield ev,
                        None => break,
                    }
                }
                _ = recheck.tick() => {
                    // Re-resolve is_active + permissions + the revocation epoch.
                    // Tear the stream down if the account was deactivated/removed,
                    // LOGGED OUT, or lost the baseline subscribe permission;
                    // otherwise refresh the snapshot used to route
                    // Permission-audience events (so a user who loses an admin
                    // perm stops receiving its events).
                    match S::recheck(user_id, session_id, token_ver).await {
                        RecheckOutcome::Refresh(principal) => {
                            transient_in_a_row = 0;
                            S::registry().refresh(conn_id, principal);
                        }
                        // Account removed/deactivated or baseline lost → tear down.
                        RecheckOutcome::TearDown => break,
                        // Transient DB error → keep the stream; retry next tick
                        // (don't drop an otherwise-valid connection on a blip),
                        // but never go on unverified: a run of failures ends it.
                        RecheckOutcome::Transient => {
                            transient_in_a_row += 1;
                            if transient_in_a_row >= MAX_CONSECUTIVE_TRANSIENT_RECHECKS {
                                tracing::warn!(
                                    %conn_id,
                                    %user_id,
                                    failed_rechecks = transient_in_a_row,
                                    "closing a sync stream: its access could not be re-checked"
                                );
                                break;
                            }
                        }
                    }
                }
                _ = &mut sleep => break,
            }
        }
    };

    Ok((
        StatusCode::OK,
        Sse::new(stream).keep_alive(KeepAlive::default()),
    ))
}

/// Unregisters its connection from the app's registry on drop, covering every
/// way a stream can end (including a client that simply disappears).
struct ConnGuard<S: SyncSurface>(Uuid, PhantomData<S>);

impl<S: SyncSurface> Drop for ConnGuard<S> {
    fn drop(&mut self) {
        S::registry().unregister(self.0);
    }
}

fn subscribe_sync_docs<S: SyncSurface>(op: TransformOperation) -> TransformOperation {
    with_permission::<S::BaselinePerms>(op)
        .id("Sync.subscribe")
        .tag("Sync")
        .summary("Subscribe to realtime cross-device sync events via SSE")
        .description(
            "Server-Sent Events stream of `{entity, action, id}` change \
             notifications scoped to the authenticated user (and the \
             permission-/group-visibility rules per entity). The client \
             refetches the changed entity via its normal REST endpoint, so \
             no row data crosses this channel. The first frame (`connected`) \
             carries a connection id to echo back as `X-Sync-Connection-Id` \
             on mutations for self-echo suppression. The stream closes when \
             the access token expires or the account loses access.",
        )
        .response::<200, Json<S::Wire>>()
        .response_with::<401, (), _>(|res| res.description("Unauthorized"))
        .response_with::<429, (), _>(|res| res.description("Too many open sync connections"))
}

/// Mountable realtime-sync router: `GET /sync/subscribe`, generic over the app's
/// identity resolver `R` and sync surface `S`. Mount it under `/api`.
pub fn sync_routes<R, S>() -> ApiRouter
where
    R: IdentityResolver,
    S: SyncSurface,
    S::Principal: From<(R::User, Vec<R::Group>)>,
{
    ApiRouter::new().api_route(
        "/sync/subscribe",
        get_with(subscribe_sync::<R, S>, subscribe_sync_docs::<S>),
    )
}
