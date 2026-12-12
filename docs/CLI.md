# PiuLink Windows CLI

Windows 整合安装包会安装控制端的 `piulink.exe` 和被控端的 `piulink-host.exe`。可从各自的安装目录运行，或在 PowerShell 中使用完整路径。另行构建的控制端便携包也附带 `piulink.exe`。

```powershell
$client = "$env:ProgramFiles\ATIPiu Labs\PiuLink Client\piulink.exe"
$hostCli = "$env:ProgramFiles\ATIPiu Labs\PiuLink Host\piulink-host.exe"
& $client --help
& $hostCli --help
```

## 客户端

| 命令 | 用途 |
| --- | --- |
| `hosts [--json]` | 读取当前 Windows 用户在 PiuLink Client 保存的主机列表与配置 ID。 |
| `discover [--json]` | 在局域网发现 Host。 |
| `probe <host> [--json]` | 检查 Host 的 GameStream TCP 端口。 |
| `apps <host> [--json]` | 列出已配对 Host 发布的应用。 |
| `displays <host> [--json]` | 通过配对证书读取 Host 的屏幕、设备 ID 和支持的模式。 |
| `stream <host> <app> [选项]` | 启动串流窗口，等待窗口关闭。 |
| `quit <host>` | 请求 Host 结束当前应用。 |
| `wake <host> [mac]` | 使用保存的 MAC 地址或传入的 MAC 地址发送 Wake-on-LAN 包。 |
| `diagnose [--json] [--upload] [--dry-run] [--yes] [--description TEXT]` | 无状态输出仅含应用信息与脱敏事件码的诊断 JSON；加 `--upload --dry-run` 仅本地预览，经确认后加 `--yes` 上传。 |
| `upload-logs [--json] [--dry-run] [--yes] [--description TEXT]` | 先用 `--dry-run --json` 无状态生成脱敏预览，经用户明确允许后再传入 `--yes` 上传客户端日志。 |

`<host>` 支持保存的名称、配置 ID、IPv4、IPv6 或主机名，包括 Tailscale 地址。重名时用 `hosts` 列出的 ID。指定端口时用 `host:port` 或 `[IPv6]:port`。连接身份与同一 Windows 用户下的 PiuLink Client 图形界面共用。首次连接启用了设备授权的 Host 时，请先在图形客户端完成密码验证、主机确认或邀请链接授权。

```powershell
& $client discover --json
& $client apps my-host
& $client displays my-host --json
& $client stream my-host Desktop --resolution 1920x1080 --fps 60 --bitrate 20000
```

`stream` 默认读取保存的串流配置，直接使用未保存的地址时采用客户端默认值。可用 `--resolution`、`--fps`、`--bitrate`（Kbps）、`--display-id` 和 `--display-mode` 覆盖单次连接。显示模式支持 `windowed`、`fullscreen` 和 `borderless`。

启用了访问审批的 Host 会识别已配对设备。Host 要求单次审批时，请在受控电脑端确认。如果还需要验证 Host 身份或输入密码，请先在图形客户端连接。关闭窗口或按 Ctrl+C 断开本地串流，需要结束 Host 上的应用时执行 `quit`。

## 主机

在运行 Host 的电脑上，以设置过 Sunshine 安全控制的 Windows 用户运行命令。

| 命令 | 用途 |
| --- | --- |
| `doctor [--json]` | 检查引擎、网络、防火墙与显卡。 |
| `check [--json] [--upload] [--dry-run] [--yes]` | 运行无状态完整连接自检（端口、监听、服务与设备状态），加 `--upload --dry-run` 本地生成脱敏预览，经确认后上传。 |
| `upload-logs [--json] [--dry-run] [--yes] [--description TEXT]` | 无状态预览仅含应用信息的脱敏主机诊断报告，经用户确认后上传。 |
| `status [--json]` | 查看发布应用数、配对客户端数、当前活动串流与保留应用状态。 |
| `end-stream` | 结束当前 Sunshine 应用和串流。 |
| `repair-desktop` | 调用 Host 的桌面恢复流程。 |

```powershell
& $hostCli doctor --json
& $hostCli status
```

支持 `--json` 的命令将 JSON 输出到标准输出，错误写到标准错误。退出码 `0` 表示成功，`1` 表示执行失败，`2` 表示 `doctor` 检查未就绪或 `probe` 未连通，`64` 表示用法错误，`130` 表示取消正在等待或串流的命令。

## 本地 AI + CLI 无状态诊断与 Skill 规范

为了让 Claude Code / Codex / 本地大模型稳定协助排查问题，客户端 `piulink` 与主机端 `piulink-host` 的诊断命令均采用**无状态单次 JSON 接口**，仓库同时提供标准化的跨 Agent 技能说明 [PiuLink AI 诊断 Skill](../skills/piulink-diagnose/SKILL.md)：

```powershell
# 1. 只读无状态探测（不读取 stdin、不做网络上传）
& $client diagnose --json
& $hostCli check --json

# 2. 生成上传负载的脱敏预览（--dry-run 完全本地运行）
& $client upload-logs --dry-run --json --description "切换分辨率后超时"
& $hostCli upload-logs --dry-run --json
```

如需将脱敏摘要上传以便进一步排查，AI 必须先把 `--dry-run --json` 返回的 `payload`（仅含版本号、粗粒度系统/架构信息与事件码白名单，不含用户名、电脑名、IP 地址、密钥、邀请链接或文件路径）展示给用户；非交互管道未传 `--yes` 时会以退出码 `2` 拒绝上传，**仅在用户明确允许后**才通过交互确认或传入 `--yes` 发起上传：

```powershell
& $client upload-logs --yes --json --description "切换分辨率后超时"
& $hostCli upload-logs --yes --json
```

## 从源码运行

```powershell
dotnet run --project apps/windows-host/src/PiuLink.Host.Cli -c Release -- status --json
cargo run --manifest-path apps/windows-client/rust-client/Cargo.toml --release --bin piulink -- hosts --json
```

串流命令需要与 `piulink.exe` 放在同一目录的 Rust 播放器。可使用 Windows 整合安装包安装的版本，或按 Windows 客户端的构建流程生成完整便携包。
