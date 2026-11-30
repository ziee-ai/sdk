//! Port claiming for the SDK test harness — a reservation, not a check.
//!
//! ## The contract
//!
//! **Exclusive across threads AND processes: the port is dead from the moment
//! [`claim_port`] returns until the caller's child has bound it.** After the
//! readiness check succeeds, [`release_port`] (or the RAII guard in
//! [`crate::TestHarness::start`]) releases the claim: from that point the
//! child's own kernel bind owns the port, so nobody can be handed it again
//! while the child lives.
//!
//! The exclusivity substrate is the shared test database every harness process
//! already connects to ([`crate::admin_database_url`]): each candidate is
//! guarded by a session-scoped advisory lock `pg_try_advisory_lock(
//! 0x74657374, <port>)` (the two-int4 form) on ONE dedicated connection.
//! A candidate is returned only when it is BOTH lock-acquired AND OS-probe-free,
//! and every harness claimer — another thread, another process of one worktree,
//! another worktree on the host — contends on the same key space, so two
//! harness claimers can never receive the same port while the winner's lock
//! session lives. `pg_try_advisory_lock` never blocks: a contended key simply
//! falls through to the next candidate, which is what makes this a per-port
//! lock and never a `start()` serialization.
//!
//! ## The probe
//!
//! Under the lock, the candidate is probed with `TcpListener::bind("127.0.0.1",
//! <port>)` and dropped. A foreign plain listener (not a harness claimer) has
//! no lock but owns the OS bind, so the probe refuses the port and the failed
//! candidate's lock is released again.
//!
//! ## The residual this reservation does NOT close
//!
//! Harness-vs-harness aliasing — in-binary AND cross-process — is impossible
//! under the reservation: every harness claimer contends on the same key space.
//! The remaining residual is a NON-harness process stealing the port in the
//! probe→child-bind window whose 200 answers the readiness poll while the
//! harness's own child is STILL ALIVE and has not yet attempted bind: in that
//! sub-case `poll_readiness` returns Ready (200 + `try_wait` alive), the
//! reservation is released at Ready, and the child's later bind failure is NOT
//! observed — there is no liveness check after the release. That sub-case is
//! NOT closed by this fix: the backstop converts only the DEAD-child sequence
//! (the child exits at bind) into a bounded re-claim + diagnostics panic; the
//! alive-slow-child sequence stays silent.
//!
//! ## Boundaries
//!
//! Advisory locks are PER DATABASE (PostgreSQL `lockfuncs.c`: the lock tag's
//! field1 is `MyDatabaseId`), so this reservation serializes claimers whose
//! `admin_database_url()` points at ONE cluster AND one admin database — which
//! is the harness's construction: the default and the environment both point
//! every harness consumer at the same shared cluster/database. Two unrelated
//! clusters (or two deliberately different `DATABASE_URL` databases) would not
//! serialize; that is a documented scope limit, not a hole.
//!
//! The key namespace is disjoint from every existing advisory-lock user in the
//! cluster: they all use the ONE-int8-key form, and PostgreSQL gives it a
//! DIFFERENT lock tag than the two-int4 form (lockfuncs.c `field4 = 1` vs
//! `SET_LOCKTAG_INT32`'s `field4 = 2`), so no value can collide for ANY key.
//! Within the two-int4 namespace the port space (classid [`PORT_SPACE_CLASSID`])
//! and the template-build space (classid [`TEMPLATE_SPACE_CLASSID`]) are
//! separated by their classids.
//!
//! ## Session-end auto-release
//!
//! The advisory lock lives on one dedicated connection owned by a short-lived
//! holder thread (see [`claim_port`]). If the process dies without releasing,
//! Postgres ends the session when the socket closes and the lock vanishes —
//! no PID-probing or stale-reclaim machinery is needed. The same property is
//! what makes the template-build lock (see
//! [`crate::TestHarness::start`]'s template builder) safe against a dead
//! holder.
//!
//! The durability boundary is the flip side of that property: the reservation
//! lasts EXACTLY as long as the holder's PG session. If that connection dies
//! before the child binds (Postgres restart, idle/keepalive teardown, network
//! blip on the shared cluster), exclusivity is silently lost and a second
//! claimer may take the same port — the base race's window reopens. The
//! backstop (child-death detection + bounded re-claim, in
//! [`crate::TestHarness::start`]) is the recovery path for that case.

use std::collections::HashMap;
use std::net::TcpListener;
use std::sync::mpsc;
use std::sync::Mutex;

use sqlx::postgres::PgConnection;
use sqlx::Connection;
use sqlx::Row;

/// Advisory-lock classid (high 32 bits of the two-int4 key) for the PORT
/// space. `0x74657374` is "test" as four ASCII bytes — the distinctive-value
/// discipline of the app's `REAPER_ADVISORY_KEY` (0x6379_746f_7261_7000). The
/// two-int4 form is a DIFFERENT lock tag than the one-int8 form every existing
/// cluster user binds (lockfuncs.c `field4 = 2` vs `1`), so this namespace is
/// disjoint from them for ANY value, not by magic-number choice.
pub(crate) const PORT_SPACE_CLASSID: i32 = 0x7465_7374;

/// Advisory-lock classid for the TEMPLATE-build space ("temp"); the same
/// disjointness argument as [`PORT_SPACE_CLASSID`].
pub(crate) const TEMPLATE_SPACE_CLASSID: i32 = 0x7465_6d70;

/// Maximum candidates per claim: the preferred list first, then
/// `portpicker::pick_unused_port()` draws. Bounded so a fully occupied port
/// space costs a bounded number of round-trips before the panic.
const MAX_CANDIDATES: usize = 64;

/// This process's outstanding claims, keyed by port: the release side of
/// [`release_port`]. Each entry is the channel to that claim's holder thread.
static CLAIMS: std::sync::LazyLock<Mutex<HashMap<u16, mpsc::Sender<()>>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// Claim one port for a spawn: exclusive across threads AND processes from this
/// return until [`release_port`]. Panics when no candidate can be reserved,
/// naming the preferred list, the ports tried and the last error.
///
/// The call is SYNC (claim-level callers use plain `std::thread`s with no
/// tokio runtime), so the work runs on a short-lived holder thread with its OWN
/// current-thread runtime + its own single Postgres connection — the
/// dedicated-thread-with-its-own-runtime pattern already proven by the per-test
/// DB reaper — which then parks until the claim is released.
pub fn claim_port(preferred: &[u16]) -> u16 {
    let admin_url = crate::admin_database_url();
    let preferred: Vec<u16> = preferred.to_vec();
    let (tx_outcome, rx_outcome) = mpsc::channel();
    let (tx_release, rx_release) = mpsc::channel();
    std::thread::Builder::new()
        .name("harness-port-claim".to_string())
        .spawn(move || claim_holder(&admin_url, preferred, tx_outcome, rx_release))
        .expect("spawn port-claim holder thread");
    match rx_outcome.recv().expect("port-claim holder thread panicked") {
        Ok(port) => {
            // Register the release channel BEFORE returning: the caller can
            // only act on the port once this function is back, and the registry
            // must already point at the holder for `release_port` to work.
            CLAIMS.lock().unwrap().insert(port, tx_release);
            port
        }
        Err(msg) => panic!("No free TCP port available for TestServer: {msg}"),
    }
}

/// Release a port claimed in this process. Idempotent: a port not currently
/// claimed here is a no-op. Wakes the claim's holder thread, which releases the
/// advisory lock and closes its connection (session end is the crash backstop).
pub fn release_port(port: u16) {
    if let Some(tx) = CLAIMS.lock().unwrap().remove(&port) {
        let _ = tx.send(());
    }
}

/// The holder thread body: owns the runtime + the claim connection, runs the
/// candidate loop, reports the winner, then parks until released.
fn claim_holder(
    admin_url: &str,
    preferred: Vec<u16>,
    tx_outcome: mpsc::Sender<Result<u16, String>>,
    rx_release: mpsc::Receiver<()>,
) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = tx_outcome.send(Err(format!("no runtime for the port claim: {e}")));
            return;
        }
    };
    rt.block_on(claim_runner(admin_url, preferred, tx_outcome, rx_release));
}

/// The candidate loop itself, on the holder thread's runtime. The outcome is
/// sent BEFORE parking, so the caller is handed the winner without waiting for
/// the reservation's release; the loop then parks until the caller releases it.
async fn claim_runner(
    admin_url: &str,
    preferred: Vec<u16>,
    tx_outcome: mpsc::Sender<Result<u16, String>>,
    rx_release: mpsc::Receiver<()>,
) {
    let mut conn = match PgConnection::connect(admin_url).await {
        Ok(conn) => conn,
        Err(e) => {
            let _ = tx_outcome.send(Err(format!(
                "connect the shared test database for the port claim: {e}"
            )));
            return;
        }
    };

    // Bounded candidate list: preferred ports first (deduped), then picker draws.
    let mut candidates: Vec<u16> = Vec::new();
    for &p in &preferred {
        if p != 0 && !candidates.contains(&p) {
            candidates.push(p);
        }
    }
    while candidates.len() < MAX_CANDIDATES {
        match portpicker::pick_unused_port() {
            Some(p) if p != 0 && !candidates.contains(&p) => candidates.push(p),
            Some(_) => {}          // duplicate draw — the loop draws again
            None => break,         // the picker itself reports no free port left
        }
    }

    let mut tried: Vec<u16> = Vec::new();
    let mut last_error: Option<String> = None;
    for cand in candidates {
        tried.push(cand);
        let key = (PORT_SPACE_CLASSID, cand as i32);

        // (a) The reservation: only one claimer anywhere can hold this key.
        let locked = match try_lock(&mut conn, key).await {
            Ok(locked) => locked,
            Err(e) => {
                let _ = tx_outcome.send(Err(format!("advisory-lock {cand} failed: {e}")));
                return;
            }
        };
        if !locked {
            last_error = Some(format!("advisory lock for {cand} is held by another claimer"));
            continue;
        }

        // (b) Under the lock, the OS probe: refuse a port a plain listener owns.
        match TcpListener::bind(("127.0.0.1", cand)) {
            Ok(listener) => drop(listener),
            Err(e) => {
                last_error = Some(format!("probe bind {cand} failed: {e}"));
                // Give the lock back so the candidate is not wasted for the
                // whole claim duration (best-effort; session end is the
                // backstop).
                let _ = try_unlock(&mut conn, key).await;
                continue;
            }
        }

        // Winner: hand it to the caller FIRST — the caller cannot release the
        // reservation before it holds the port — then park until released.
        let _ = tx_outcome.send(Ok(cand));
        let _ = rx_release.recv();
        let _ = try_unlock(&mut conn, key).await;
        let _ = conn.close().await;
        return;
    }

    let _ = tx_outcome.send(Err(format!(
        "preferred {preferred:?}, tried {tried:?}, last error: {}",
        last_error.unwrap_or_else(|| "no candidates".to_string())
    )));
}

async fn try_lock(conn: &mut PgConnection, key: (i32, i32)) -> Result<bool, sqlx::Error> {
    let row = sqlx::query("SELECT pg_try_advisory_lock($1::int4, $2::int4)")
        .bind(key.0)
        .bind(key.1)
        .fetch_one(&mut *conn)
        .await?;
    Ok(row.get::<bool, _>(0))
}

async fn try_unlock(conn: &mut PgConnection, key: (i32, i32)) -> Result<bool, sqlx::Error> {
    let row = sqlx::query("SELECT pg_advisory_unlock($1::int4, $2::int4)")
        .bind(key.0)
        .bind(key.1)
        .fetch_one(&mut *conn)
        .await?;
    Ok(row.get::<bool, _>(0))
}
