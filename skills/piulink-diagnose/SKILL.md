---
name: piulink-diagnose
description: Stateless CLI diagnostic playbook for external AI agents (Claude Code, Codex, local LLMs) to troubleshoot PiuLink client and host connection, streaming, pairing, and display issues and safely upload anonymized app-only logs only after explicit user consent.
---

# PiuLink Stateless AI Diagnostic Playbook

> **给用户的说明（中文）**：遇到连接、黑屏、锁屏或端口问题时，可以让 AI 使用本 Skill 进行无状态一键排查与修复。本 Skill 还内置了**自动上传脱敏诊断日志**功能——在执行实际上传前，AI **必须先通过 `--dry-run` 展示即将发送的完整内容并征求你的明确同意，由你检查确认不包含任何个人隐私信息后才会提交**。

Use this skill whenever the user asks you to diagnose a PiuLink streaming, connection, pairing, custom-port, or display issue, or when an exception needs anonymized diagnostic log submission.

## Core Design Principles

1. **Stateless Single-Shot CLI**: Every `piulink` and `piulink-host` diagnostic command runs once, mutates no persistent state, holds no background daemon session, and returns structured JSON (`--json`) with deterministic exit codes:
   - `0`: Healthy / ready / dry-run succeeded
   - `1`: Operation or execution failure
   - `2`: Service/network self-check failed (`check`, `doctor`, `probe`), or upload paused pending explicit user confirmation
   - `64`: Invalid arguments
2. **Privacy First (Zero Secrets / Zero PII)**:
   - NEVER pass saved hostnames, personal IP addresses, usernames, passwords, PINs, pairing keys, or invite links into shared reports or unredacted upload descriptions.
   - All upload payloads are strictly app-only metadata (`schema`, `platform`, `version`, coarse `[env: OS | Cores | Display/GPU]`, and allowlisted event codes).

## Locate Binaries

On Windows (installed suite):

```powershell
$client  = "$env:ProgramFiles\ATIPiu Labs\PiuLink Client\piulink.exe"
$hostCli = "$env:ProgramFiles\ATIPiu Labs\PiuLink Host\piulink-host.exe"
```

When running directly from a source checkout:

```powershell
# Host CLI
dotnet run --project apps/windows-host/src/PiuLink.Host.Cli -c Release -- check --json
# Client CLI
cargo run --manifest-path apps/windows-client/rust-client/Cargo.toml --release --bin piulink -- diagnose --json
```

## Step 1 — Run Read-Only Stateless Probes

Collect app-only telemetry first without modifying configuration or prompting the user yet:

- **Client machine** (safe: returns version, coarse env, saved host count only — never hostnames or IPs):
  ```powershell
  & $client diagnose --json
  ```
- **Host machine** (safe: checks `PiuLinkRustStream`, `SunshineService`, port block listeners, local `/serverinfo`, GPU, firewall):
  ```powershell
  & $hostCli check --json
  & $hostCli doctor --json
  & $hostCli port
  ```
- **Targeted reachability check** (replace `<host>` with the target only locally for diagnosis):
  ```powershell
  & $client probe <host[:port]> --json
  & $hostCli probe <host[:port]>
  ```

## Step 2 — Decision Tree for Root Cause

| Symptom / Field | Likely Cause | Recommended Action |
| --- | --- | --- |
| `Services.PiuLinkRustStream != "Running"` | Streaming service stopped or blocked | Ask user to run `Start-Service PiuLinkRustStream` (elevated) or repair installation |
| `Listeners["TCP/<base>(HTTP)"] == "NotListening"` or `LoopbackOnly` | Port conflict or binding failure on default `48989` (or custom port) | Run `piulink-host port` to check derived ports; change base port via `piulink-host set-port <port>` + service restart |
| `LocalServerInfo != "Ready"` | AV/firewall blocking `piulink-stream-host.exe` or service starting up | Inspect Host firewall rules and check `Suggestions` array in `piulink-host check --json` |
| `CredentialReady == false` | Secure Sunshine control credential missing for current Windows user | Launch `PiuLink Host` UI once under that Windows user account |
| `piulink probe <host>` returns exit `2` (`isReachable: false`) | Wrong base port (`48989` vs custom), LAN/Tailscale unreachable, or Host firewall blocking incoming TCP | Compare `piulink-host port` on Host vs Client custom port setting |
| Recent `connect.*` event `reason` (`tls`, `rejected`, `timeout`, `refused`, `offline`) | `tls`/`rejected`: unverified or revoked pairing -> re-pair PIN (`piulink pair` + `piulink-host pair`). `timeout`/`refused`/`offline`: host asleep, wrong port, or firewall | Guide user through exact corrective step |
| Black screen / stuck virtual display after disconnect | Display topology not restored cleanly | Run `piulink-host repair-desktop` on the Host |

## Step 3 — Mandatory Privacy-First Upload Protocol

Never trigger an upload silently. Always use the two-phase stateless protocol:

1. **Dry-Run Preview (100% Stateless, Zero Network Traffic)**:
   ```powershell
   & $client upload-logs --dry-run --json --description "<brief symptom without personal data>"
   # or for Host:
   & $hostCli upload-logs --dry-run --json --description "<brief symptom without personal data>"
   ```
   Also supported combined with self-check:
   ```powershell
   & $hostCli check --json --upload --dry-run
   ```
2. **Verify & Present to User**:
   - Inspect the returned JSON `payload` (`schema`, `platform`, `version`, `description`, `events`).
   - Confirm no personal IPs, usernames, hostnames, keys, or invite links remain (strings matching those are automatically scrubbed to `[ip]`, `[path]`, `[url]`, `[redacted]`).
   - Show the user the exact `payload` summary and explicitly ask whether they approve uploading.
3. **Upload Only After Explicit User Approval**:
   - Do **not** pass `--yes` until the user explicitly confirms in chat.
   - Once approved, execute:
     ```powershell
     & $client upload-logs --yes --json --description "<same brief symptom>"
     # or for Host:
     & $hostCli upload-logs --yes --json --description "<same brief symptom>"
     ```
   - Report the returned 20-character `receipt` ID to the user.
