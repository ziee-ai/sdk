//! How long a sign-in provider may keep us waiting, and what an admin is told
//! when it does not answer. Every outbound call of every provider kind goes
//! through these limits: with the network down, "test this provider" and
//! "enable" must end with an answer, not hang on the operating system's.

use std::error::Error;
use std::time::Duration;

use ziee_framework::url_validator::{
    OutboundUrlError, OutboundUrlPolicy, validate_outbound_url, validated_client_builder,
};

use super::AuthError;

/// Name lookup + TCP + TLS of one call. Longer than the name lookup's own
/// limit, so an outage is reported as the lookup failure it is.
pub(super) const CONNECT_LIMIT: Duration = Duration::from_secs(7);

/// One whole call: connecting, sending and reading the full answer.
pub(super) const REQUEST_LIMIT: Duration = Duration::from_secs(8);

/// One admin check of a provider (discovery + credential probe together).
/// Below the 15 s after which the admin screen reads as stuck.
pub(super) const PROBE_LIMIT: Duration = Duration::from_secs(10);

const NETWORK_HINT: &str =
    "Check the provider's address and this server's internet connection, then try again.";

pub(super) fn no_answer(limit: Duration) -> String {
    format!(
        "the sign-in provider did not answer within {} seconds. {NETWORK_HINT}",
        limit.as_secs_f32()
    )
}

/// DEV_LOCAL in debug builds (the testcontainer mocks bind loopback),
/// public addresses only in release.
fn policy() -> OutboundUrlPolicy {
    if cfg!(debug_assertions) {
        OutboundUrlPolicy::DEV_LOCAL
    } else {
        OutboundUrlPolicy::PUBLIC_HTTP_OR_HTTPS
    }
}

/// The SSRF-guarded client every provider call uses, with the limits above.
pub(super) fn provider_client() -> reqwest::Result<reqwest::Client> {
    client_with(CONNECT_LIMIT, REQUEST_LIMIT)
}

fn client_with(connect: Duration, request: Duration) -> reqwest::Result<reqwest::Client> {
    validated_client_builder(policy())
        .connect_timeout(connect)
        .timeout(request)
        .build()
}

/// `validate_outbound_url` for one configured address, off the async runtime
/// (it blocks for the name lookup). `field` names the setting to the admin.
pub(super) async fn check_url(field: &'static str, url: &str) -> Result<(), AuthError> {
    let owned = url.to_string();
    let checked = tokio::task::spawn_blocking(move || validate_outbound_url(&owned, &policy()))
        .await
        .map_err(|e| AuthError::InternalError(format!("{field} check stopped: {e}")))?;
    match checked {
        Ok(_) => Ok(()),
        Err(OutboundUrlError::DnsFailed { host, source })
            if source.kind() == std::io::ErrorKind::TimedOut =>
        {
            Err(AuthError::ConnectionFailed(format!(
                "could not look up the provider's address '{host}': {source}. {NETWORK_HINT}"
            )))
        }
        Err(e) => Err(AuthError::ConfigurationError(format!(
            "{field} failed safety check: {e}"
        ))),
    }
}

/// What went wrong with one call, for an admin. The OAuth crates wrap the
/// transport error and print only "Request failed"; the reason sits further
/// down the source chain.
pub(super) fn call_failure(error: &(dyn Error + 'static)) -> String {
    let mut link = Some(error);
    while let Some(e) = link {
        if let Some(http) = e.downcast_ref::<reqwest::Error>() {
            if http.is_timeout() {
                return no_answer(if http.is_connect() { CONNECT_LIMIT } else { REQUEST_LIMIT });
            }
            if http.is_connect() {
                let reason = root_cause(http);
                return format!("could not connect to the sign-in provider ({reason}). {NETWORK_HINT}");
            }
        }
        link = e.source();
    }
    error.to_string()
}

fn root_cause(error: &(dyn Error + 'static)) -> String {
    let mut last = error;
    while let Some(next) = last.source() {
        last = next;
    }
    last.to_string()
}

#[cfg(test)]
pub(super) mod silent {
    /// A local server that accepts every connection and never answers.
    pub(crate) async fn server() -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let task = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });
        (addr, task)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_call_to_a_silent_server_ends_with_a_plain_reason() {
        let (addr, server) = silent::server().await;
        let short = Duration::from_millis(200);
        let client = client_with(short, short).expect("client");
        let call = client.get(format!("http://{addr}/")).send();
        let err = tokio::time::timeout(Duration::from_secs(5), call)
            .await
            .expect("the client must stop by itself")
            .expect_err("a silent server is a failure");
        assert!(call_failure(&err).contains("did not answer within"), "{}", call_failure(&err));
        server.abort();
    }

    #[tokio::test]
    async fn a_refused_connection_says_it_could_not_connect() {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = closed.local_addr().expect("addr");
        drop(closed);
        let client = provider_client().expect("client");
        let err = client.get(format!("http://{addr}/")).send().await.expect_err("refused");
        assert!(call_failure(&err).starts_with("could not connect"), "{}", call_failure(&err));
    }

    #[tokio::test]
    async fn a_blocked_address_is_still_refused() {
        let err = check_url("issuer_url", "http://10.0.0.5/oidc").await.expect_err("private");
        assert!(matches!(&err, AuthError::ConfigurationError(m)
            if m.starts_with("issuer_url failed safety check")), "{err}");
    }

    #[test]
    fn the_limits_nest() {
        assert!(ziee_framework::url_validator::NAME_LOOKUP_LIMIT < CONNECT_LIMIT);
        assert!(CONNECT_LIMIT < REQUEST_LIMIT && REQUEST_LIMIT < PROBE_LIMIT);
        assert!(PROBE_LIMIT < Duration::from_secs(15));
    }
}
