# PiuLink 界面与功能审阅

本轮覆盖 Windows Client、Windows Host、macOS Client、Linux Client、Linux Host 和 iOS Client。macOS 与 Linux 的控制端共享 Avalonia 实现。Windows 客户端和主机端也有各自的独立启动路径。平台原生设备、应用签名、系统权限与完整串流单独验收。

## 设计风格

| 检查项 | 本轮结果 | 后续验收 |
| --- | --- | --- |
| 信息层级 | 共享桌面端用固定导航区、滚动内容区和状态栏组织远程控制、设备、设置和更新。主操作用高亮按钮，次级操作按组放置。 | 对照 Windows 日间方案补系统主题切换，检查 macOS 和 Linux 的字体回退、系统缩放与键盘焦点。 |
| 尺寸与对齐 | 桌面端按统一边距排布标题、输入标签和控件，设置和动作组允许换行。Windows 日志按钮组在窄窗允许换行，复制反馈在独立位置。 | 在 macOS Retina、Linux 100% 与 200% 缩放、iPhone 和 iPad 横竖屏逐页对照。 |
| 弹窗 | 共享桌面端的配对、连接与移除确认使用统一标题、文字和操作区，默认取消。密码框空值禁用提交。Windows 清日志和 Tailscale 敏感操作使用主题确认。 | 走查其余弹窗的 Enter、Esc、关闭、取消、错误和重复提交，尤其是更新、上传、审批和系统原生选择器。 |
| 可访问性 | 共享桌面端增加输入标签关系、可访问状态更新和导航焦点样式。iOS 硬件按键映射新增 XCTest 定位标识。 | 测试 VoiceOver、Narrator、Orca、放大文字和高对比模式。 |

## 入口与按钮验收

**通过**表示本轮有控件或运行时证据。**源码确认**表示代码入口存在，仍待实际依赖或原生运行时验证。

| 端和页面 | 入口或按钮 | 验证结果 |
| --- | --- | --- |
| Windows Client 导航 | 远程控制、我的设备、画面声音、输入、允许连接、屏幕、网络、服务、外观、帮助 | 既有 WPF 导航、表单、布局与路由测试通过。 |
| Windows Client 连接 | 地址输入、连接、最近记录、刷新应用、首次配对、授权、串流断开和重连 | 添加、取消、空地址、同机地址、保存和发现结果已有自动化。实际 Host 授权后串流、应用切换、断开及重连待测。 |
| Windows Client 设备与设置 | 设备选择、唤醒、SSH、删除、模式、应用并重连、输入映射、屏幕和缩放 | 设备切换、默认和缺失屏幕选项与偏好保存已有自动化。SSH、唤醒、真实热切屏、键鼠接管待测。 |
| Windows Client / Host 日志 | 打开、刷新、复制、清空、确认、取消、打开目录 | Client 和 Host 的窄窗布局、取消保留及确认删除隔离日志通过。真实上传和系统目录动作待测。 |
| Windows Host 连接与邀请 | 打开邀请设置、启用、复制、二维码、收起、历史、撤销、文件发送 | 邀请确认和取消、二维码弹窗高度与按钮布局已有隔离验证。邀请服务、跨设备扫码、文件发送与保存回执待测。 |
| Windows Host 设备及服务 | 设备授权、移除配对、应用管理、屏幕管理、SSH、Tailscale、服务、驱动、更新、Web 访问 | 源码确认。Tailscale 退出和阻止入站连接确认已设为默认取消，真实操作需隔离账户和原生设备。 |
| Windows 安装与维护 | 组件选择、安装目录、前进、后退、取消、修复、卸载 | 安装器和维护流程位于 [Windows Suite](../apps/windows-suite/README.md)。本轮未执行系统级安装、升级或卸载。 |
| macOS / Linux Client 导航 | 远程控制、我的设备、串流设置、帮助与更新 | 共享 Avalonia 控件四条路由通过，640 DIP 主操作可用。 |
| macOS / Linux Client 设备 | 添加、邀请打洞、发现、选择、断开 P2P、移除、确认、取消 | 共享控件验证了地址添加、双页面选中同步、直连设备禁用断开 P2P、移除确认与取消。真实 LAN 发现、P2P 和连续连接待原生验收。 |
| macOS / Linux Client 串流 | 应用选择、刷新、首次配对、开始串流、核对、密码、请求主机授权、取消 | 测试验证了载入最近主机及应用。内核启动、PIN、授权和视频输入链路待原生验收。 |
| macOS / Linux Client 设置 | 分辨率、帧率、码率、窗口模式、编码、HDR、垂直同步、帧节奏、声道、主机播放、失焦静音、鼠标、手柄、按键映射、引擎路径、读取和选择主机屏幕、保存 | 共享控件测试覆盖已存配置恢复、单主机保存、切换主机隔离、保存屏幕标识和屏幕缺失提示。原生引擎、屏幕接口与硬件支持待验。 |
| macOS / Linux Client 支持 | 检查和下载更新、选择旧包、查看和刷新日志、清空、取消、上传 | 源码确认；本轮新增清空确认。原生选择器、真实下载、上传回执和失败重试待测。 |
| Linux Client 文件传输 | 刷新设备、发送、取消当前文件、继续发送、结束批次 | 源码确认。需要 Linux Host 与已配对设备测试接收回执、取消和续传。 |
| Linux Host | 启停、诊断、PIN、邀请、信令服务配置、应用和设备列表、SSH 审批、文件传输、显示查询 | CLI 和 systemd，无主机 GUI。更换、恢复与锁定邀请服务已有隔离测试脚本；当前环境仅完成编译和 Shell 检查。 |
| iOS Client | 首页、添加、设备授权、设置、按键映射、更新、日志、串流工具 | 见 [iOS 界面审阅](../apps/ios-client/UI-REVIEW.md)。 |

## 对齐 Windows 的主要缺口

- macOS Client 与 Linux Client 已有邀请、设备选择、配对和外部串流引擎，并新增连接前选屏。仍需移植 Windows 的串流中切换屏幕、显示缩放、窗口集中、唤醒和 SSH 入口、自动重连及相应反馈。Linux 客户端的发送文件依赖本机 Linux Host。macOS 缺同等接收端与文件服务。
- Linux Host 需要主机端界面与服务集成，并补设备管理、屏幕租约与恢复、虚拟麦克风等功能。Wayland、X11 和 Windows 的显示驱动机制各不相同，验收以用户操作结果为准。
- 目前仓库没有 macOS Host。若要在 macOS 被控，需要单独实现采集、编码、屏幕录制与辅助功能授权、输入注入和服务生命周期。控制端包装无法提供这些能力。
- iOS 源码已包含客户端和有限接收能力，仍需原生检查桌面端对标能力，包括文件、SSH 和 Host 显示管理。

## 可复现检查

```text
dotnet run -c Release --project apps/macos-client/tests/PiuLink.Desktop.Ui.Tests -- work/cross-desktop-review
dotnet run -c Release --project apps/windows-client/tests/PiuLink.Client.Ui.Tests -- work/windows-ui-review
dotnet build -c Release apps/linux-host/src/PiuLink.Host.Linux
bash apps/linux-host/tests/invite-service.sh apps/linux-host/src/PiuLink.Host.Linux/bin/Release/net8.0/PiuLink.Host.Linux.dll
```

Avalonia 检查会打开窗口并输出截图，需要图形会话。Windows 留存的共享界面截图只能说明本次实际渲染的结果。macOS 原生运行需要 macOS 和 Xcode，iOS XCTest 需要 Apple 模拟器，Linux 原生主机与桌面测试需运行实际 Linux 图形会话。

## Windows Rust Host 0.2.191 实机升级

| 检查 | 结果 |
| --- | --- |
| 从 Sunshine 0.2.190 升级 | Windows Installer 返回 0，已安装 Host 的文件版本为 0.2.191.0。Rust Windows 服务与交互会话中的 Rust 引擎均启动。 |
| 继承主机身份 | 已安装引擎的 GameStream `/serverinfo` 返回 200，主机 ID 与迁移状态文件一致。GameStream TLS 握手提供的证书与迁移前的证书一致。 |
| 配对记录、应用与显示信息 | 已安装引擎的管理接口返回 2 条配对记录、2 个应用及本机物理屏幕。记录可读。已配对设备重新建立串流仍需验证。 |
| Android 首次核对和授权超时 | 模拟器显示的主机公钥标识与迁移证书一致。「请求主机授权」等待结束后显示超时及重试说明。主机「仅允许本次」、画面、声音、输入、断开和重连仍需实测。 |
| Windows Client 已配对显示读取 | 本机测试客户端没有对应地址的唯一已配对 Host。需要使用独立的已配对 Windows Client 库存来测试。 |
| 实际失败回滚 | 确认旧版 MSI 及所需 CAB 文件存在，候选包把旧版卸载安排在安装事务内。尚未执行升级失败注入或实机回滚。 |

## Rust Host 0.2.194 媒体验证

- Windows Installer 行政展开成功。包内 Host 文件版本为 `0.2.194.0`，引擎 SHA-256 与本轮构建一致。系统服务仍为已安装的 `0.2.191`。
- 本机实测了画面停顿与编码进程退出的恢复，在同一显示器上取得新关键帧和后续帧。恢复后的 GDI 采集通过了再次请求关键帧的检查，原 Windows Graphics Capture 采集的持续出帧仍需复测。
- 本机 GDI 与 libx265 路径取得了两帧可解码的 1280×720 HEVC。当前主机没有 NVIDIA GPU，NVENC 路径需另外验证。
- 本机 WASAPI 默认输出端点重开通过。使用已安装包中的 `opus.dll`，测了双声道、5.1、7.1，多种声道映射，以及 5 ms 和 10 ms 分帧的 Opus 编解码与定长包。Android 端播放、输入和重连仍需授权后的真实串流。

## Android 取消授权与 Rust Host 0.2.195

| 检查 | 结果 |
| --- | --- |
| Android 等待时取消 | API 36 模拟器观察到授权 TCP 连接数从等待前的 0 变为等待中的 1，取消后恢复为 0。141 个 JVM 测试和 4 个设备测试通过。 |
| Host 结束断开的客户端请求 | Windows Host 核心测试使用回环 TLS 和设备密钥，确认客户端取消后 Host 结束等待且没有登记设备。密码、单次授权和信任路径的核心测试通过。安装后的 WPF 弹窗关闭仍待实测。 |
| 0.2.195 安装包 | Windows Installer 行政展开成功，`PiuLink.Host.Core.dll` 与本轮发布暂存文件的 SHA-256 一致。包内 Rust 主程序、服务程序与 FFmpeg 的 SHA-256 均与打包输入一致。本机仍运行 0.2.191。 |

## Rust Host 0.2.196 实机升级与 Android 配对

- Windows Installer 返回 0，磁盘上的 Host 文件版本为 `0.2.196.0`，Rust 服务及交互会话内的 Host 和引擎运行。管理接口在配对前返回 2 条配对记录、2 个应用和物理显示器的 12 个模式。
- Android API 36 模拟器从本机局域网地址发现 Host。首次核对框中的公钥标识与升级后 Host 证书的公钥摘要一致。请求授权后，Host 配对记录增至 3 条，Android 进入串流 Activity。
- Android 停在显示准备阶段，随后显示「主机仍在恢复显示器」和重试入口。Host 没有活动串流，显示恢复事务停在 `AwaitingEngine`，故障为等待引擎配置协调。画面、音频、输入、断开和重连仍待验证。

## Rust Host 0.2.197 显示恢复候选

- `616dbef` 让显示恢复进程识别 `piulink-stream-host`。如果管理接口已成功返回状态，则本轮也不会把引擎判为退出。Host Release 构建和显示恢复测试通过。
- `0.2.197` 的 MSI 行政展开成功，展开后的 Host 应用 DLL、核心 DLL 和网页访问程序的 SHA-256 均与发布暂存文件一致。实机安装返回 `1602`，现有 `0.2.196` 服务仍运行。升级后能否清理原显示事务及恢复 Android 串流仍待实测。

### 0.2.196 手动恢复后复用 Android 配对

- 已安装 Host 的 `piulink-host repair-desktop` 返回 0，原 `AwaitingEngine` 事务清除。Android 的「重试连接」复用了已有配对，Host 的配对记录仍为 3 条。
- Android 实际完成 Desktop 启动、RTSP 握手、控制、画面、音频和输入通道的建立。HEVC `1920×1080 @ 60` 会话约 12 秒后以 `-101`（收到视频流量但没有完整视频帧）终止。画面和音频播放、输入执行、正常断开仍待确认。自动恢复修复仍需在安装 `0.2.197` 后复测。
