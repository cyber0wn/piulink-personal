use rand::{rngs::OsRng, RngCore};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    io,
    sync::Mutex,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789!%&()=-";
const TOKEN_BYTES: usize = 32;
const LIFETIME: Duration = Duration::from_secs(3600);

/// A successful Basic authorization authenticates the configured account. Its
/// stored credential generation scopes the token, independent of header casing.
pub fn scope(state: &Value) -> [u8; 32] {
    let mut fingerprint = Sha256::new();
    for field in ["username", "salt", "password"] {
        let bytes = state[field].as_str().unwrap_or_default().as_bytes();
        fingerprint.update((bytes.len() as u64).to_le_bytes());
        fingerprint.update(bytes);
    }
    fingerprint.finalize().into()
}

pub fn allowed_origins(port: u16, origin: Option<&str>, referer: Option<&str>) -> bool {
    let local = [
        format!("https://localhost:{port}"),
        format!("https://127.0.0.1:{port}"),
    ];
    origin.is_none_or(|origin| local.iter().any(|url| origin == url))
        && referer.is_none_or(|referer| {
            local.iter().any(|url| {
                referer == url
                    || referer
                        .strip_prefix(url)
                        .is_some_and(|tail| tail.starts_with('/'))
            })
        })
}

struct Entry {
    scope: [u8; 32],
    token: Zeroizing<[u8; TOKEN_BYTES]>,
    expires: Instant,
}

#[derive(Default)]
pub struct Tokens(Mutex<Option<Entry>>);

#[derive(Debug, PartialEq, Eq)]
pub enum Rejected {
    Invalid,
    Expired,
}

impl Rejected {
    pub fn message(&self) -> &'static str {
        match self {
            Self::Invalid => "Invalid CSRF token",
            Self::Expired => "CSRF token expired",
        }
    }
}

pub fn random_alphabet<const N: usize>() -> io::Result<Zeroizing<[u8; N]>> {
    let mut random = Zeroizing::new([0u8; N]);
    let mut output = Zeroizing::new([0u8; N]);
    let limit = 256 - 256 % ALPHABET.len();
    let mut next = 0;
    // Reject values outside a whole multiple of the alphabet so the
    // character distribution stays uniform.
    while next < N {
        OsRng
            .try_fill_bytes(&mut *random)
            .map_err(io::Error::other)?;
        for &byte in &*random {
            let byte = usize::from(byte);
            if byte < limit {
                output[next] = ALPHABET[byte % ALPHABET.len()];
                next += 1;
                if next == N {
                    break;
                }
            }
        }
    }
    Ok(output)
}

impl Tokens {
    pub fn issue(&self, scope: [u8; 32]) -> io::Result<String> {
        let token = random_alphabet::<TOKEN_BYTES>()?;
        let text = std::str::from_utf8(&*token).unwrap().to_owned();
        self.remember(scope, token, Instant::now());
        Ok(text)
    }

    fn remember(&self, scope: [u8; 32], token: Zeroizing<[u8; TOKEN_BYTES]>, now: Instant) {
        // The admin HTTPS server has exactly one configured Basic account.
        *self.0.lock().unwrap() = Some(Entry {
            scope,
            token,
            expires: now + LIFETIME,
        });
    }

    pub fn verify(&self, scope: [u8; 32], presented: &str) -> Result<(), Rejected> {
        self.verify_at(scope, presented, Instant::now())
    }

    fn verify_at(&self, scope: [u8; 32], presented: &str, now: Instant) -> Result<(), Rejected> {
        let mut slot = self.0.lock().unwrap();
        let entry = slot.as_ref().ok_or(Rejected::Invalid)?;
        if entry.scope != scope {
            return Err(Rejected::Invalid);
        }
        if entry.expires < now {
            *slot = None;
            return Err(Rejected::Expired);
        }
        if !bool::from(entry.token.as_slice().ct_eq(presented.as_bytes())) {
            return Err(Rejected::Invalid);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn credential_generation_and_expiry_are_enforced() {
        let tokens = Tokens::default();
        let old = scope(&json!({"username":"qa","salt":"first","password":"same"}));
        let replacement = scope(&json!({"username":"qa","salt":"second","password":"same"}));
        let now = Instant::now();
        tokens.remember(old, Zeroizing::new([b'A'; TOKEN_BYTES]), now);
        let value = "A".repeat(TOKEN_BYTES);
        assert_eq!(tokens.verify_at(old, &value, now + LIFETIME), Ok(()));
        assert_eq!(
            tokens.verify_at(replacement, &value, now),
            Err(Rejected::Invalid)
        );
        let after = now + LIFETIME + Duration::from_millis(1);
        assert_eq!(tokens.verify_at(old, &value, after), Err(Rejected::Expired));
        assert_eq!(tokens.verify_at(old, &value, after), Err(Rejected::Invalid));
    }
}
