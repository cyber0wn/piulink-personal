use serde::{Deserialize, Serialize};

pub(crate) const CAPTURE_PIPE_PREFIX: &str = r"\\.\pipe\PiuLinkSecureCapture-";
#[allow(dead_code)]
pub(crate) const MAX_CAPTURE_REQUEST_BYTES: usize = 8192;
pub(crate) const CAPTURE_STATUS_OK: u8 = 0;
#[allow(dead_code)]
pub(crate) const CAPTURE_STATUS_ERROR: u8 = 1;

const MAX_ARGS: usize = 24;
const MAX_ARG_LEN: usize = 64;
const ALLOWED_ENV_KEYS: &[&str] = &[
    "PIULINK_CAPTURE_CURSOR",
    "PIULINK_CAPTURE_WAKE",
    "PIULINK_NVENC_REALTIME_HAGS",
    "PIULINK_CAPTURE_NVENC_PRESET",
    "PIULINK_CAPTURE_NVENC_MULTIPASS",
    "PIULINK_CAPTURE_NVENC_SPLIT",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CaptureSpawnRequest {
    pub stdin_read: u64,
    pub stdout_write: u64,
    pub stderr_write: u64,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

fn valid_arg_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_ARG_LEN
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'-'))
}

fn valid_env_value(value: &str) -> bool {
    value.len() <= MAX_ARG_LEN
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(crate) fn validate_request(req: &CaptureSpawnRequest) -> bool {
    if req.stdin_read == 0 || req.stdout_write == 0 || req.stderr_write == 0 {
        return false;
    }
    if req.args.is_empty() || req.args.len() > MAX_ARGS {
        return false;
    }
    if !req.args.iter().all(|arg| valid_arg_token(arg)) {
        return false;
    }
    let first = req.args[0].as_str();
    let allowed_head = first == "--nvenc"
        || first == "--gdi"
        || (!first.is_empty() && first.bytes().all(|b| b.is_ascii_digit()));
    if !allowed_head {
        return false;
    }
    req.env.len() <= ALLOWED_ENV_KEYS.len()
        && req.env.iter().all(|(k, v)| {
            ALLOWED_ENV_KEYS.contains(&k.as_str()) && valid_env_value(v)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_expected_capture_arguments_and_env() {
        let valid = CaptureSpawnRequest {
            stdin_read: 100,
            stdout_write: 104,
            stderr_write: 108,
            args: vec![
                "--nvenc".into(),
                "ddx".into(),
                "0".into(),
                "65537".into(),
                "1920".into(),
                "1080".into(),
                "60/1".into(),
                "2".into(),
                "0".into(),
                "20000".into(),
                "0".into(),
            ],
            env: vec![
                ("PIULINK_CAPTURE_CURSOR".into(), "1".into()),
                ("PIULINK_CAPTURE_WAKE".into(), "1".into()),
                ("PIULINK_NVENC_REALTIME_HAGS".into(), "0".into()),
            ],
        };
        assert!(validate_request(&valid));

        let gdi = CaptureSpawnRequest {
            args: vec![
                "--gdi".into(),
                "65537".into(),
                "1920".into(),
                "1080".into(),
                "60/1".into(),
            ],
            ..valid.clone()
        };
        assert!(validate_request(&gdi));

        let legacy_duplication = CaptureSpawnRequest {
            args: vec![
                "0".into(),
                "1920".into(),
                "1080".into(),
                "60/1".into(),
                "2".into(),
                "65537".into(),
                "--bgra".into(),
            ],
            ..valid.clone()
        };
        assert!(validate_request(&legacy_duplication));
    }

    #[test]
    fn rejects_disallowed_arguments_or_environment_keys() {
        let mut bad_head = CaptureSpawnRequest {
            stdin_read: 1,
            stdout_write: 2,
            stderr_write: 3,
            args: vec!["--publish-capture".into()],
            env: vec![],
        };
        assert!(!validate_request(&bad_head));

        bad_head.args = vec!["--nvenc".into(), "a b".into()];
        assert!(!validate_request(&bad_head));

        bad_head.args = vec!["--nvenc".into(), "ddx".into()];
        bad_head.env = vec![("PATH".into(), "evil".into())];
        assert!(!validate_request(&bad_head));

        bad_head.env = vec![];
        bad_head.stdin_read = 0;
        assert!(!validate_request(&bad_head));
    }
}
