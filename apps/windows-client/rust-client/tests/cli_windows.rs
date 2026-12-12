#![cfg(windows)]

use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    net::TcpListener,
    path::PathBuf,
    process::{Command, Output, Stdio},
};
use uuid::Uuid;

struct UserData(PathBuf);

impl UserData {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("piulink-cli-test-{}", Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn hosts_file(&self) -> PathBuf {
        self.0
            .join("ATIPiu Labs")
            .join("PiuLink Client")
            .join("hosts.json")
    }

    fn run(&self, args: &[&str], input: Option<&[u8]>) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_piulink"));
        command
            .env("LOCALAPPDATA", &self.0)
            .args(args)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        if let Some(input) = input {
            child.stdin.take().unwrap().write_all(input).unwrap();
        }
        child.wait_with_output().unwrap()
    }
}

impl Drop for UserData {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn json_output(output: Output, expected: i32) -> Value {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn saved_profiles_keep_the_legacy_json_contract_and_private_fields() {
    let local = UserData::new();
    let save = json_output(
        local.run(
            &["save-host", "客厅", "--target-stdin", "--json"],
            Some(b"localhost\r\n"),
        ),
        0,
    );
    let id = save["id"].as_str().unwrap();
    assert_eq!(
        save,
        json!({"id": id, "name": "客厅", "address": "localhost"})
    );

    let path = local.hosts_file();
    let mut existing: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    existing[0]["inviteLink"] = "synthetic-invite-must-never-be-printed".into();
    existing[0]["accessHostKey"] = "synthetic-key-must-never-be-printed".into();
    existing[0]["lastConnectedAt"] = "2026-12-02T00:00:00Z".into();
    existing[0]["recentApplications"] = json!(["Desktop"]);
    existing[0]["macAddress"] = "00:AA:BB:CC:DD:EE".into();
    fs::write(&path, serde_json::to_vec(&existing).unwrap()).unwrap();

    let configured = json_output(
        local.run(
            &[
                "configure-host",
                id,
                "--resolution",
                "1920x1080",
                "--display-id",
                "display_1",
                "--bitrate",
                "14000",
                "--json",
            ],
            None,
        ),
        0,
    );
    assert_eq!(configured["displayId"], "display_1");
    assert_eq!(configured["streamSettings"]["resolution"], "1920x1080");
    assert_eq!(configured["streamSettings"]["bitrateKbps"], 14000);
    assert_eq!(configured["streamSettings"]["autoBitrate"], false);
    assert_eq!(configured["streamSettings"]["enableYuv444"], false);
    assert!(configured.get("inviteLink").is_none());

    let hosts = json_output(local.run(&["hosts", "--json"], None), 0);
    let host = &hosts[0];
    assert_eq!(host["id"], id);
    assert_eq!(host["createdAt"], existing[0]["createdAt"]);
    assert_eq!(host["lastConnectedAt"], existing[0]["lastConnectedAt"]);
    assert_eq!(host["recentApplications"], json!(["Desktop"]));
    assert_eq!(host["macAddress"], "00:AA:BB:CC:DD:EE");
    assert!(host.get("inviteLink").is_none());
    assert!(host.get("accessHostKey").is_none());
    let stored: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(stored[0]["inviteLink"], existing[0]["inviteLink"]);
    assert_eq!(stored[0]["accessHostKey"], existing[0]["accessHostKey"]);

    let removed = json_output(local.run(&["remove-host", id, "--json"], None), 0);
    assert_eq!(removed, json!({"removed": id}));
    assert_eq!(
        json_output(local.run(&["hosts", "--json"], None), 0),
        json!([])
    );
}

#[test]
fn probe_uses_a_plain_tcp_port_and_reports_refusals_as_exit_two() {
    let local = UserData::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let connected = json_output(local.run(&["probe", &address, "--json"], None), 0);
    assert_eq!(connected["isReachable"], true);
    assert!(connected["latency"].as_str().unwrap().starts_with("00:00:"));
    assert!(connected["error"].is_null());
    drop(listener);

    let refused = json_output(local.run(&["probe", &address, "--json"], None), 2);
    assert_eq!(refused["isReachable"], false);
    assert!(refused["latency"].is_null());
    assert!(refused["detail"].as_str().unwrap().contains(&address));
}

#[test]
fn diagnose_returns_app_only_json_and_upload_requires_confirmation() {
    let local = UserData::new();
    let _ = json_output(
        local.run(
            &["save-host", "MySecretHomePC", "--target-stdin", "--json"],
            Some(b"192.168.55.99\r\n"),
        ),
        0,
    );

    let log_dir = local.0.join("ATIPiu Labs").join("PiuLink Client").join("logs");
    fs::create_dir_all(&log_dir).unwrap();
    fs::write(
        log_dir.join("piulink-client-20261205-rust-00.jsonl"),
        "{\"ts\":\"2026-12-05T10:00:00Z\",\"level\":\"INFO\",\"event\":\"app.start\",\"module\":\"native-client\"}\r\n",
    )
    .unwrap();

    let diag_out = local.run(&["diagnose", "--json"], None);
    let diag = json_output(diag_out, 0);
    assert_eq!(diag["scope"], "app-only");
    assert_eq!(diag["savedHostCount"], 1);
    let rendered = serde_json::to_string(&diag).unwrap();
    assert!(!rendered.contains("MySecretHomePC"));
    assert!(!rendered.contains("192.168.55.99"));
    assert!(!diag["recentEvents"].as_array().unwrap().is_empty());

    let dry_run = json_output(
        local.run(
            &[
                "upload-logs",
                "--dry-run",
                "--json",
                "--description",
                "error connecting 192.168.55.99",
            ],
            None,
        ),
        0,
    );
    assert_eq!(dry_run["dryRun"], true);
    assert_eq!(dry_run["scope"], "app-only");
    let desc = dry_run["payload"]["description"].as_str().unwrap();
    assert!(!desc.contains("192.168.55.99"));
    assert!(desc.contains("[ip]"));

    let combined = json_output(local.run(&["diagnose", "--json", "--dry-run", "--description", "password: demo-value"], None), 0);
    assert_eq!(combined["report"]["savedHostCount"], 1);
    assert_eq!(combined["dryRun"], true);
    assert!(!combined.to_string().contains("demo-value"));

    let upload_refused = local.run(
        &["upload-logs", "--json", "--description", "error connecting 192.168.55.99"],
        None,
    );
    assert_eq!(upload_refused.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&upload_refused.stderr);
    assert!(stderr.contains("User confirmation required"));
    assert!(!stderr.contains("192.168.55.99"));
    assert!(stderr.contains("[ip]"));
}

#[test]
fn invalid_usage_writes_only_to_stderr() {
    let local = UserData::new();
    let cases: &[(&[&str], Option<&[u8]>)] = &[
        (&["--json", "hosts"], None),
        (&["probe", "localhost:0", "--json"], None),
        (&["pair", "localhost"], None),
        (&["wake", "localhost", "invalid"], None),
    ];
    for &(args, input) in cases {
        let result = local.run(args, input);
        assert_eq!(result.status.code(), Some(64), "{args:?}");
        assert!(result.stdout.is_empty());
        assert!(!result.stderr.is_empty());
    }
}
