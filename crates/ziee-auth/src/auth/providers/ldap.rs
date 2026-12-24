// Auth provider infrastructure - part of future auth system

use async_trait::async_trait;
use ldap3::{Ldap, LdapConnAsync, LdapConnSettings, LdapError, Scope, SearchEntry};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use super::limits::{CONNECT_LIMIT, REQUEST_LIMIT, no_answer};
use super::{AuthError, AuthProvider, AuthProviderTrait, AuthResult, UserAttributes};

/// Escape a string for safe inclusion in an LDAP search filter, per
/// RFC 4515 § 3 (Search Filter String Representation).
///
/// LDAP filter parsers treat `*`, `(`, `)`, `\`, and NUL as syntax.
/// Without escaping, a username like `admin)(uid=*` slips past
/// `(uid={username})` and turns the filter into `(uid=admin)(uid=*)`
/// — every user in the directory matches. Closes 01-auth F-04 (High).
pub fn escape_ldap_filter(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'\\' => out.push_str("\\5c"),
            b'*' => out.push_str("\\2a"),
            b'(' => out.push_str("\\28"),
            b')' => out.push_str("\\29"),
            0 => out.push_str("\\00"),
            // ASCII printable (per RFC 4515 — only the 5 above need escape).
            // Multibyte UTF-8 is passed through; LDAP filter syntax
            // requires the directory's encoding to handle it.
            _ => out.push(b as char),
        }
    }
    out
}

/// Escape a string for safe inclusion in an LDAP DN attribute value,
/// per RFC 4514 § 2.4 (Converting an AttributeValue from ASN.1 to a
/// String).
///
/// DN parsers treat `,`, `+`, `"`, `\`, `<`, `>`, `;` as RDN separators
/// or special syntax; leading space / `#` and trailing space also need
/// escaping. Without this, a username like `admin,ou=admins,dc=corp`
/// in `uid={username},ou=users,dc=corp` becomes a different RDN entirely.
/// Closes 01-auth F-04 (High).
pub fn escape_ldap_dn(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        let is_first = i == 0;
        let is_last = i == chars.len() - 1;
        match c {
            ',' | '+' | '"' | '\\' | '<' | '>' | ';' | '=' => {
                out.push('\\');
                out.push(*c);
            }
            ' ' if is_first || is_last => out.push_str("\\20"),
            '#' if is_first => out.push_str("\\23"),
            '\0' => out.push_str("\\00"),
            _ => out.push(*c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_escape_blocks_classic_bypass() {
        // The classic LDAP injection that bypasses a username filter.
        let attacker = "admin)(uid=*";
        let safe = escape_ldap_filter(attacker);
        assert!(!safe.contains('('), "unescaped '(' would close the filter");
        assert!(!safe.contains(')'), "unescaped ')' would inject syntax");
        assert!(!safe.contains('*'), "unescaped '*' would wildcard-match");
        assert_eq!(safe, "admin\\29\\28uid=\\2a");
    }

    #[test]
    fn filter_escape_blocks_null_byte_truncation() {
        let attacker = "admin\0and_extra";
        let safe = escape_ldap_filter(attacker);
        assert_eq!(safe, "admin\\00and_extra");
    }

    #[test]
    fn filter_escape_passes_through_safe_input() {
        assert_eq!(escape_ldap_filter("alice"), "alice");
        assert_eq!(escape_ldap_filter("user.name+tag"), "user.name+tag");
    }

    #[test]
    fn dn_escape_blocks_rdn_injection() {
        // Attacker tries to break out of uid={username},ou=users,dc=corp
        // and land in ou=admins,dc=corp instead. The fix prefixes every
        // `,` and `=` with `\` so the LDAP DN parser keeps them as data,
        // not as RDN syntax.
        let attacker = "admin,ou=admins,dc=corp";
        let safe = escape_ldap_dn(attacker);
        assert_eq!(safe, "admin\\,ou\\=admins\\,dc\\=corp");
        // Verify no unescaped comma remains (every `,` must be preceded by `\`).
        let bytes = safe.as_bytes();
        for (i, b) in bytes.iter().enumerate() {
            if *b == b',' {
                assert!(
                    i > 0 && bytes[i - 1] == b'\\',
                    "unescaped comma at index {i} in {safe:?}"
                );
            }
        }
    }

    #[test]
    fn dn_escape_handles_leading_space_and_hash() {
        assert_eq!(escape_ldap_dn(" admin"), "\\20admin");
        assert_eq!(escape_ldap_dn("#admin"), "\\23admin");
        assert_eq!(escape_ldap_dn("admin "), "admin\\20");
    }

    #[test]
    fn dn_escape_passes_through_safe_input() {
        assert_eq!(escape_ldap_dn("alice"), "alice");
    }
}

fn timed_out(error: &LdapError) -> bool {
    matches!(error, LdapError::Timeout { .. })
}

fn ldap_failure(error: &LdapError) -> String {
    if timed_out(error) { no_answer(CONNECT_LIMIT) } else { error.to_string() }
}

/// A failed bind or search. Silence is a connection failure, never wrong
/// credentials or a wrong setting.
fn operation_failure(error: LdapError, what: &str, kind: fn(String) -> AuthError) -> AuthError {
    if timed_out(&error) {
        return AuthError::ConnectionFailed(no_answer(REQUEST_LIMIT));
    }
    kind(format!("{what}: {error}"))
}

/// LDAP provider configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LdapConfig {
    /// LDAP server URL (ldap://hostname:port or ldaps://hostname:port)
    pub url: String,
    /// Base DN for user searches
    pub base_dn: String,
    /// Search filter template (use {username} as placeholder)
    pub search_filter: String,
    /// Bind DN template (use {username} as placeholder), or search then bind
    pub bind_dn_template: Option<String>,
    /// Admin bind DN for search-then-bind flow
    pub admin_bind_dn: Option<String>,
    /// Admin password for search-then-bind flow
    pub admin_password: Option<String>,
    /// Attribute mapping
    pub attribute_mapping: LdapAttributeMapping,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LdapAttributeMapping {
    pub username: String,             // Default: "sAMAccountName" or "uid"
    pub email: String,                // Default: "mail"
    pub display_name: Option<String>, // Default: "displayName"
    pub first_name: Option<String>,   // Default: "givenName"
    pub last_name: Option<String>,    // Default: "sn"
    pub groups: Option<String>,       // Default: "memberOf"
}

impl Default for LdapAttributeMapping {
    fn default() -> Self {
        Self {
            username: "sAMAccountName".to_string(),
            email: "mail".to_string(),
            display_name: Some("displayName".to_string()),
            first_name: Some("givenName".to_string()),
            last_name: Some("sn".to_string()),
            groups: Some("memberOf".to_string()),
        }
    }
}

pub struct LdapAuthProvider {
    name: String,
    config: LdapConfig,
    raw_config: serde_json::Value,
}

impl LdapAuthProvider {
    pub fn new(provider: &AuthProvider, _pool: PgPool) -> Result<Self, AuthError> {
        let config: LdapConfig = serde_json::from_value(provider.config.clone()).map_err(|e| {
            AuthError::ConfigurationError(format!("Invalid LDAP configuration: {}", e))
        })?;

        Ok(Self {
            name: provider.name.clone(),
            config,
            raw_config: provider.config.clone(),
        })
    }

    /// One connection attempt, for at most [`CONNECT_LIMIT`].
    async fn connect(&self) -> Result<(LdapConnAsync, Ldap), LdapError> {
        let settings = LdapConnSettings::new().set_conn_timeout(CONNECT_LIMIT);
        LdapConnAsync::with_settings(settings, &self.config.url).await
    }

    /// Establish an LDAP connection, retrying ONLY the connection step on
    /// transient network failures with exponential backoff. Bind/search are
    /// deliberately NOT retried here — those failures are auth/config errors
    /// (retrying a bind could lock the account), not transient.
    async fn connect_with_retry(&self) -> Result<(LdapConnAsync, Ldap), AuthError> {
        const MAX_ATTEMPTS: u32 = 3;
        let mut attempt = 0;
        loop {
            attempt += 1;
            match self.connect().await {
                Ok(pair) => return Ok(pair),
                // A server that stayed silent for the whole limit gets no
                // second wait; only a quick failure is worth a retry.
                Err(e) if timed_out(&e) => {
                    return Err(AuthError::ConnectionFailed(ldap_failure(&e)));
                }
                Err(e) if attempt < MAX_ATTEMPTS => {
                    let delay =
                        std::time::Duration::from_millis(300 * 2u64.pow(attempt - 1));
                    tracing::warn!(
                        "LDAP connect to {} failed: {e}; retrying in {delay:?} (attempt {attempt}/{MAX_ATTEMPTS})",
                        self.config.url
                    );
                    tokio::time::sleep(delay).await;
                }
                Err(e) => {
                    return Err(AuthError::ConnectionFailed(format!(
                        "Failed to connect to LDAP after {MAX_ATTEMPTS} attempts: {e}"
                    )));
                }
            }
        }
    }

    /// Bind, and refuse every answer but success. ldap3 returns `Ok` for any
    /// answer the server gives, "wrong password" (code 49) included: only
    /// `success()` reads the code. Every bind goes through here.
    async fn bind(
        ldap: &mut Ldap,
        dn: &str,
        password: &str,
        what: &str,
        kind: fn(String) -> AuthError,
    ) -> Result<(), AuthError> {
        ldap.with_timeout(REQUEST_LIMIT)
            .simple_bind(dn, password)
            .await
            .and_then(|answer| answer.success())
            .map(|_| ())
            .map_err(|e| operation_failure(e, what, kind))
    }

    async fn search_user(&self, username: &str) -> Result<Option<SearchEntry>, AuthError> {
        // Connect to LDAP (with transient-failure retry)
        let (conn, mut ldap) = self.connect_with_retry().await?;

        ldap3::drive!(conn);

        // Bind as admin if configured
        if let (Some(admin_dn), Some(admin_pw)) =
            (&self.config.admin_bind_dn, &self.config.admin_password)
        {
            Self::bind(&mut ldap, admin_dn, admin_pw, "Admin bind failed", AuthError::ConfigurationError)
                .await?;
        }

        // Search for user. RFC 4515 escape on the username so an
        // attacker can't break out of the filter — closes 01-auth F-04.
        let filter = self
            .config
            .search_filter
            .replace("{username}", &escape_ldap_filter(username));
        let (rs, _res) = ldap
            .with_timeout(REQUEST_LIMIT)
            .search(&self.config.base_dn, Scope::Subtree, &filter, vec!["*"])
            .await
            .map_err(|e| operation_failure(e, "LDAP search failed", AuthError::InternalError))?
            .success()
            .map_err(|e| AuthError::InternalError(format!("LDAP search error: {}", e)))?;

        let _ = ldap.unbind().await;

        // Return first result
        Ok(rs.into_iter().next().map(SearchEntry::construct))
    }
}

#[async_trait]
impl AuthProviderTrait for LdapAuthProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn provider_type(&self) -> &str {
        "ldap"
    }

    async fn authenticate(&self, username: &str, password: &str) -> Result<AuthResult, AuthError> {
        // A bind with a name and an empty password is an "unauthenticated
        // bind" (RFC 4513 section 5.1.2): many servers answer success to it.
        if password.is_empty() || username.trim().is_empty() {
            return Err(AuthError::InvalidCredentials(
                "a username and a password are required".to_string(),
            ));
        }

        // Determine bind DN
        let bind_dn = if let Some(template) = &self.config.bind_dn_template {
            // Direct bind with template. RFC 4514 escape on the username
            // so an attacker can't break out of the RDN — closes
            // 01-auth F-04.
            template.replace("{username}", &escape_ldap_dn(username))
        } else {
            // Search-then-bind flow
            let user_entry = self.search_user(username).await?.ok_or_else(|| {
                AuthError::UserNotFound(format!("User '{}' not found in LDAP", username))
            })?;

            user_entry.dn
        };

        // Connect and bind as user (connection retried on transient failure)
        let (conn, mut ldap) = self.connect_with_retry().await?;

        ldap3::drive!(conn);

        // Attempt bind with user credentials
        Self::bind(&mut ldap, &bind_dn, password, "LDAP bind failed", AuthError::InvalidCredentials)
            .await?;

        // If bind succeeded, search for user attributes
        let user_entry = self.search_user(username).await?.ok_or_else(|| {
            AuthError::UserNotFound(format!(
                "User '{}' not found after authentication",
                username
            ))
        })?;

        let _ = ldap.unbind().await;

        // Extract attributes
        let attrs = &user_entry.attrs;
        let get_attr = |name: &str| -> Option<String> {
            attrs
                .get(name)
                .and_then(|v| v.first())
                .map(|s| s.to_string())
        };

        let username_attr = get_attr(&self.config.attribute_mapping.username)
            .unwrap_or_else(|| username.to_string());
        let email = get_attr(&self.config.attribute_mapping.email).unwrap_or_default();

        let display_name = self
            .config
            .attribute_mapping
            .display_name
            .as_ref()
            .and_then(|attr| get_attr(attr));
        let first_name = self
            .config
            .attribute_mapping
            .first_name
            .as_ref()
            .and_then(|attr| get_attr(attr));
        let last_name = self
            .config
            .attribute_mapping
            .last_name
            .as_ref()
            .and_then(|attr| get_attr(attr));

        // Extract groups
        let groups = self
            .config
            .attribute_mapping
            .groups
            .as_ref()
            .and_then(|attr| attrs.get(attr))
            .map(|v| v.iter().map(String::from).collect())
            .unwrap_or_default();

        Ok(AuthResult {
            external_id: user_entry.dn.clone(),
            external_username: Some(username_attr.clone()),
            external_email: Some(email.clone()),
            metadata: serde_json::json!({
                "provider": "ldap",
                "dn": user_entry.dn,
                "auth_method": "bind"
            }),
            attributes: UserAttributes {
                username: username_attr,
                email,
                display_name,
                first_name,
                last_name,
                groups,
            },
        })
    }

    async fn test_connection(&self) -> Result<String, AuthError> {
        // Test connection by attempting to connect and bind (if admin credentials provided)
        let (conn, mut ldap) = self.connect().await.map_err(|e| {
            AuthError::ConnectionFailed(format!("Failed to connect to LDAP: {}", ldap_failure(&e)))
        })?;

        ldap3::drive!(conn);

        let mut msg = "LDAP server reachable".to_string();
        if let (Some(admin_dn), Some(admin_pw)) =
            (&self.config.admin_bind_dn, &self.config.admin_password)
        {
            Self::bind(&mut ldap, admin_dn, admin_pw, "Test bind failed", AuthError::ConfigurationError)
                .await?;
            msg.push_str("; admin bind succeeded");
        }

        let _ = ldap.unbind().await;
        Ok(msg)
    }

    fn get_config(&self) -> &serde_json::Value {
        &self.raw_config
    }
}

#[cfg(test)]
mod bind_tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A directory that answers every bind with `code`; counts connections.
    async fn directory(code: u8) -> (String, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("ldap://{}", listener.local_addr().expect("addr"));
        let seen = Arc::new(AtomicUsize::new(0));
        let count = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                count.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut request = [0u8; 512];
                    // LDAPMessage: 30 len 02 01 <message id> ...
                    while socket.read(&mut request).await.is_ok_and(|n| n > 4) {
                        let answer =
                            [0x30, 0x0c, 0x02, 0x01, request[4], 0x61, 0x07, 0x0a, 0x01, code, 0x04, 0x00, 0x04, 0x00];
                        if socket.write_all(&answer).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        (url, seen)
    }

    fn provider(url: String, admin: bool, template: bool) -> LdapAuthProvider {
        LdapAuthProvider {
            name: "directory".to_string(),
            config: LdapConfig {
                url,
                base_dn: "dc=x".to_string(),
                search_filter: "(uid={username})".to_string(),
                bind_dn_template: template.then(|| "uid={username},dc=x".to_string()),
                admin_bind_dn: admin.then(|| "cn=admin,dc=x".to_string()),
                admin_password: admin.then(|| "service".to_string()),
                attribute_mapping: LdapAttributeMapping::default(),
            },
            raw_config: serde_json::Value::Null,
        }
    }

    #[tokio::test]
    async fn a_password_the_directory_refuses_is_refused_at_the_bind() {
        let (url, _) = directory(49).await;
        let err = provider(url, false, true).authenticate("fry", "wrong").await.expect_err("refused");
        assert!(matches!(&err, AuthError::InvalidCredentials(m) if m.contains("LDAP bind failed")), "{err}");
    }

    #[tokio::test]
    async fn an_empty_password_or_username_never_reaches_the_directory() {
        let (url, seen) = directory(0).await;
        let provider = provider(url, false, true);
        for (username, password) in [("fry", ""), ("", "fry"), ("  ", "fry")] {
            let err = provider.authenticate(username, password).await.expect_err("refused");
            assert!(matches!(err, AuthError::InvalidCredentials(_)), "{err}");
        }
        assert_eq!(seen.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_refused_service_account_is_a_provider_error() {
        let (url, _) = directory(49).await;
        let provider = provider(url, true, false);
        let login = provider.authenticate("fry", "fry").await.expect_err("refused");
        assert!(matches!(&login, AuthError::ConfigurationError(m) if m.contains("Admin bind failed")), "{login}");
        let test = provider.test_connection().await.expect_err("refused");
        assert!(matches!(&test, AuthError::ConfigurationError(m) if m.contains("Test bind failed")), "{test}");
    }
}
