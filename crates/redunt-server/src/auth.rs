//! Wire authentication (P1.4c).
//!
//! A **real** challenge-response handshake over the existing wire framing: the
//! server sends a fresh 32-byte nonce, the client answers with
//! `HMAC-SHA256(secret, nonce)` for its username, and the server recomputes the
//! MAC and compares it in constant time. The shared secret never crosses the
//! wire, so the handshake is already safe on its own and composes with the
//! transport encryption added in P1.4d.
//!
//! Nothing here is bespoke cryptography: [`hmac`]/[`sha2`] are the RustCrypto
//! primitives and [`getrandom`] is the OS entropy source for the nonce.
//!
//! Authentication is a **per-connection** property — there are no session tokens.
//! A connection that fails the handshake is closed; one that passes carries no
//! further credential state, which is exactly what a connection-scoped protocol
//! needs.

use std::collections::BTreeMap;

use hmac::{Hmac, Mac};
use sha2::Sha256;

/// Length of a challenge nonce, in bytes.
pub const NONCE_BYTES: usize = 32;
/// Length of an HMAC-SHA256 proof, in bytes.
pub const PROOF_BYTES: usize = 32;

type HmacSha256 = Hmac<Sha256>;

/// An authentication configuration failure.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// `REDUNT_AUTH` was neither an enable nor a disable value.
    #[error(
        "invalid REDUNT_AUTH {0:?}: expected `required`, `disabled`, `1`/`0`, or `true`/`false`"
    )]
    Mode(String),
    /// A `REDUNT_AUTH_USERS` entry was not `user:secret`.
    #[error("malformed REDUNT_AUTH_USERS entry {0:?}: expected `user:secret`")]
    Credential(String),
    /// A username appeared twice in `REDUNT_AUTH_USERS`.
    #[error("duplicate REDUNT_AUTH_USERS user {0:?}")]
    DuplicateUser(String),
    /// Authentication was required but no users were configured.
    #[error("REDUNT_AUTH=required but REDUNT_AUTH_USERS names no users")]
    NoUsers,
    /// The OS entropy source failed while generating a nonce.
    #[error("entropy source failed: {0}")]
    Entropy(String),
}

/// How the wire treats authentication, plus the credential store it verifies
/// against. Default is [`AuthConfig::disabled`] so `make dev` needs no
/// environment at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthConfig {
    required: bool,
    users: BTreeMap<String, String>,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self::disabled()
    }
}

impl AuthConfig {
    /// Authentication disabled: no handshake, every connection is served.
    pub fn disabled() -> Self {
        AuthConfig {
            required: false,
            users: BTreeMap::new(),
        }
    }

    /// Authentication required with the given `(user, secret)` credentials.
    ///
    /// Fails when a username or secret is empty, when a username is repeated, or
    /// when no users are supplied (a required-but-unsatisfiable configuration).
    pub fn required<I, U, S>(users: I) -> Result<Self, AuthError>
    where
        I: IntoIterator<Item = (U, S)>,
        U: Into<String>,
        S: Into<String>,
    {
        let mut map = BTreeMap::new();
        for (user, secret) in users {
            let (user, secret) = (user.into(), secret.into());
            if user.is_empty() || secret.is_empty() {
                return Err(AuthError::Credential(format!("{user}:{secret}")));
            }
            if map.insert(user.clone(), secret).is_some() {
                return Err(AuthError::DuplicateUser(user));
            }
        }
        if map.is_empty() {
            return Err(AuthError::NoUsers);
        }
        Ok(AuthConfig {
            required: true,
            users: map,
        })
    }

    /// Whether a handshake is required before any request is served.
    pub fn is_required(&self) -> bool {
        self.required
    }

    /// Generate a fresh challenge nonce from the OS entropy source.
    pub fn nonce(&self) -> Result<Vec<u8>, AuthError> {
        let mut buf = [0u8; NONCE_BYTES];
        getrandom::fill(&mut buf).map_err(|e| AuthError::Entropy(e.to_string()))?;
        Ok(buf.to_vec())
    }

    /// Verify `proof` for `user` against the challenge `nonce`, in constant time.
    ///
    /// An unknown user is rejected but still spends the MAC computation, so it is
    /// not distinguishable from a wrong secret by timing.
    pub fn verify(&self, user: &str, nonce: &[u8], proof: &[u8]) -> bool {
        match self.users.get(user) {
            Some(secret) => constant_time_eq(&proof_for(secret.as_bytes(), nonce), proof),
            None => {
                let _ = proof_for(b"", nonce);
                false
            }
        }
    }

    /// Read the configuration from the environment.
    ///
    /// - `REDUNT_AUTH` — `required`/`1`/`true` enables the handshake;
    ///   `disabled`/`0`/`false`/unset disables it (the default).
    /// - `REDUNT_AUTH_USERS` — a comma-separated `user:secret` list. A secret may
    ///   itself contain `:` (only the first `:` separates user from secret).
    pub fn from_env() -> Result<Self, AuthError> {
        let required = parse_mode(std::env::var("REDUNT_AUTH").ok().as_deref())?;
        let users = parse_users(&std::env::var("REDUNT_AUTH_USERS").unwrap_or_default())?;
        if required && users.is_empty() {
            return Err(AuthError::NoUsers);
        }
        Ok(AuthConfig { required, users })
    }
}

/// Compute the HMAC-SHA256 proof a client answers a challenge with.
///
/// Exposed so any client (the operator CLI, an integration test) proves the same
/// secret the server verifies.
pub fn proof(secret: &[u8], nonce: &[u8]) -> [u8; PROOF_BYTES] {
    proof_for(secret, nonce)
}

fn proof_for(secret: &[u8], nonce: &[u8]) -> [u8; PROOF_BYTES] {
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(nonce);
    let tag = mac.finalize().into_bytes();
    let mut out = [0u8; PROOF_BYTES];
    out.copy_from_slice(&tag);
    out
}

/// Constant-time byte-slice comparison. The lengths are public (a proof is always
/// [`PROOF_BYTES`] long), so only the equality check must avoid early exit.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Parse the `REDUNT_AUTH` mode flag (pure, so it is testable without the env).
fn parse_mode(raw: Option<&str>) -> Result<bool, AuthError> {
    match raw.map(str::trim) {
        None | Some("") | Some("disabled") | Some("0") | Some("false") => Ok(false),
        Some("required") | Some("1") | Some("true") => Ok(true),
        Some(other) => Err(AuthError::Mode(other.to_string())),
    }
}

/// Parse the `REDUNT_AUTH_USERS` list (pure, so it is testable without the env).
fn parse_users(raw: &str) -> Result<BTreeMap<String, String>, AuthError> {
    let mut users = BTreeMap::new();
    for entry in raw.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        let (user, secret) = entry
            .split_once(':')
            .ok_or_else(|| AuthError::Credential(entry.to_string()))?;
        if user.is_empty() || secret.is_empty() {
            return Err(AuthError::Credential(entry.to_string()));
        }
        if users.insert(user.to_string(), secret.to_string()).is_some() {
            return Err(AuthError::DuplicateUser(user.to_string()));
        }
    }
    Ok(users)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_config_requires_nothing() {
        let cfg = AuthConfig::disabled();
        assert!(!cfg.is_required());
        assert!(!cfg.verify("anyone", b"nonce", &[0u8; PROOF_BYTES]));
    }

    #[test]
    fn challenge_response_verifies_the_right_secret_only() {
        let cfg = AuthConfig::required([("alice", "s3cret"), ("bob", "hunter2")]).unwrap();
        assert!(cfg.is_required());
        let nonce = cfg.nonce().unwrap();
        assert_eq!(nonce.len(), NONCE_BYTES);

        let good = proof(b"s3cret", &nonce);
        assert_eq!(good.len(), PROOF_BYTES);
        assert!(cfg.verify("alice", &nonce, &good));
        assert!(cfg.verify("bob", &nonce, &proof(b"hunter2", &nonce)));

        // Wrong secret, wrong user, and a forged proof all fail.
        assert!(!cfg.verify("alice", &nonce, &proof(b"wrong", &nonce)));
        assert!(!cfg.verify("carol", &nonce, &good));
        assert!(!cfg.verify("alice", &nonce, &[0u8; PROOF_BYTES]));
        // A proof over a different nonce is a replay of a stale challenge.
        assert!(!cfg.verify("alice", b"other-nonce", &good));
    }

    #[test]
    fn nonces_are_unique_per_call() {
        let cfg = AuthConfig::disabled();
        let a = cfg.nonce().unwrap();
        let b = cfg.nonce().unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn required_rejects_empty_or_duplicate_users() {
        assert!(matches!(
            AuthConfig::required(Vec::<(String, String)>::new()),
            Err(AuthError::NoUsers)
        ));
        assert!(matches!(
            AuthConfig::required([("", "s")]),
            Err(AuthError::Credential(_))
        ));
        assert!(matches!(
            AuthConfig::required([("u", "")]),
            Err(AuthError::Credential(_))
        ));
        assert!(matches!(
            AuthConfig::required([("u", "a"), ("u", "b")]),
            Err(AuthError::DuplicateUser(_))
        ));
    }

    #[test]
    fn parses_the_mode_flag() {
        assert!(!parse_mode(None).unwrap());
        assert!(!parse_mode(Some("disabled")).unwrap());
        assert!(!parse_mode(Some("0")).unwrap());
        assert!(parse_mode(Some("required")).unwrap());
        assert!(parse_mode(Some("true")).unwrap());
        assert!(matches!(parse_mode(Some("maybe")), Err(AuthError::Mode(_))));
    }

    #[test]
    fn parses_the_user_list_and_keeps_colons_in_secrets() {
        let users = parse_users("alice:s3cret, bob:p:a:ss").unwrap();
        assert_eq!(users.get("alice").map(String::as_str), Some("s3cret"));
        assert_eq!(users.get("bob").map(String::as_str), Some("p:a:ss"));
        // Blank entries are ignored; a missing `:` is rejected; a repeat is an error.
        assert!(parse_users(" ").unwrap().is_empty());
        assert!(matches!(
            parse_users("nodelimiter"),
            Err(AuthError::Credential(_))
        ));
        assert!(matches!(
            parse_users("a:x,a:y"),
            Err(AuthError::DuplicateUser(_))
        ));
    }
}
