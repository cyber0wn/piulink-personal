use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::ZeroizeOnDrop;

#[derive(Default, Deserialize, ZeroizeOnDrop)]
#[serde(transparent)]
struct Password(String);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    #[serde(default)]
    current_username: String,
    #[serde(default)]
    current_password: Password,
    #[serde(default)]
    new_username: String,
    #[serde(default)]
    new_password: Password,
    #[serde(default)]
    confirm_new_password: Password,
}

impl Change {
    pub fn parse(body: &[u8]) -> Result<Self> {
        ensure!(
            body.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{'),
            "Invalid password request"
        );
        serde_json::from_slice(body).context("Invalid password request")
    }

    pub fn replacement<'a>(&'a self, profile: &Value) -> Result<(&'a str, &'a str)> {
        let username = if self.new_username.is_empty() {
            &self.current_username
        } else {
            &self.new_username
        };
        ensure!(
            !username.trim().is_empty() && !username.contains([':', '\0']),
            "Invalid Username"
        );
        ensure!(
            matches(profile, &self.current_username, &self.current_password.0),
            "Invalid Current Credentials"
        );
        ensure!(
            !self.new_password.0.is_empty() && self.new_password.0 == self.confirm_new_password.0,
            "Password Mismatch"
        );
        Ok((username, &self.new_password.0))
    }
}

fn hash(password: &str, salt: &str) -> [u8; 32] {
    // Sunshine's stored Hex<SHA256> prints the digest in reverse byte order.
    let mut digest: [u8; 32] = Sha256::new()
        .chain_update(password.as_bytes())
        .chain_update(salt.as_bytes())
        .finalize()
        .into();
    digest.reverse();
    digest
}

pub fn matches(profile: &Value, username: &str, password: &str) -> bool {
    let (Some(name), Some(salt), Some(stored)) = (
        profile["username"].as_str(),
        profile["salt"].as_str(),
        profile["password"].as_str(),
    ) else {
        return false;
    };
    if name.is_empty()
        || password.is_empty()
        || salt.is_empty()
        || !name.eq_ignore_ascii_case(username)
    {
        return false;
    }
    let mut expected = [0; 32];
    if hex::decode_to_slice(stored, &mut expected).is_err() {
        return false;
    }
    bool::from(hash(password, salt).ct_eq(&expected))
}

pub fn verifier(username: &str, password: &str, salt: &str) -> Value {
    json!({"username": username, "salt": salt, "password": hex::encode_upper(hash(password, salt))})
}

pub const FIELDS: [&str; 3] = ["username", "salt", "password"];

pub fn require_json(content_type: Option<&str>) -> Result<()> {
    let content_type = content_type.context("Content type not provided")?;
    ensure!(
        content_type
            .split(';')
            .next()
            .is_some_and(|media_type| media_type.trim().eq_ignore_ascii_case("application/json")),
        "Content type mismatch"
    );
    Ok(())
}

pub fn apply(profile: &mut Value, verifier: &Value) {
    for field in FIELDS {
        profile[field] = verifier[field].clone();
    }
}
