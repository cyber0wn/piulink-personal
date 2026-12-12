# PiuLink

PiuLink 让你从手机、平板、电视或另一台电脑连接自己的电脑，远程使用桌面和应用，也可以用手柄玩游戏。串流兼容 Moonlight 客户端。分辨率、画面比例和帧率取决于显示器、编解码硬件和网络条件。

[![播放 PiuLink 产品短片《让你的电脑，随时回到身边》，时长 1 分 03 秒](sites/downloads/static/media/film-banner.jpg)](https://blog.atipiu.org/piulink/#film)

[观看短片（1:03）](https://blog.atipiu.org/piulink/#film) · [前往官网下载](https://blog.atipiu.org/piulink/#downloads)

## Rust 开发主线

本仓库的 `main` 已集成 Windows Rust Host、Windows Client 和 Android 的 Rust 串流代码。三端的构建入口和分支协作方式见[贡献说明](CONTRIBUTING.md)。

[Rust 串流核心](engines/rust/) · [旧主线存档](https://github.com/ATIpiu/PiuLink-Community/tree/history/pre-rust-main-20261127)

## 下载与连接

官网默认通过 CDN 镜像下载并校验安装包的 SHA-256。每个文件旁也提供 GitHub 原始下载。

| 平台 | 官网下载 | GitHub 版本 |
| --- | --- | --- |
| Windows x64 | [整合版 EXE](https://blog.atipiu.org/piulink/?platform=windows#downloads) | [0.2.289](https://github.com/ATIpiu/PiuLink-Community/releases/tag/windows-0.2.289) |
| Android | [通用或 ARM64 APK](https://blog.atipiu.org/piulink/?platform=android#downloads) | [0.3.385](https://github.com/ATIpiu/PiuLink-Community/releases/tag/android-0.3.385) |
| iPhone / iPad | [ARM64 未签名 IPA](https://blog.atipiu.org/piulink/?platform=ios#downloads) | [0.1.19](https://github.com/ATIpiu/PiuLink-Community/releases/tag/ios-0.1.19) |
| 鸿蒙 | [ARM64 / x86_64 未签名 HAP](https://blog.atipiu.org/piulink/?platform=harmony#downloads) | [0.1.22](https://github.com/ATIpiu/PiuLink-Community/releases/tag/harmony-0.1.22) |
| macOS | [Apple Silicon 或 Intel ZIP](https://blog.atipiu.org/piulink/?platform=macos#downloads) | [0.1.32](https://github.com/ATIpiu/PiuLink-Community/releases/tag/macos-0.1.32) |
| Linux | [整合版、独立客户端和被控端](https://blog.atipiu.org/piulink/?platform=linux#downloads) | [ARM64 客户端 0.1.32](https://github.com/ATIpiu/PiuLink-Community/releases/tag/linux-client-0.1.32) / [整合版 0.1.8](https://github.com/ATIpiu/PiuLink-Community/releases/tag/linux-client-0.1.19) |

Windows 0.2.281、Android 0.3.378、macOS & Linux ARM64 0.1.27、iOS 0.1.17 与鸿蒙 0.1.21 已同步发布：新增 Windows 重启未登录前远程解锁与外网直连守护支持，修复 Win10/D 盘自定义目录安装 `0x80070642` 与防火墙服务关闭导致的 `0x80070643`（#22 / #8 / #16），修复双显卡多显示器扩展屏 503 竞态（#19），全端新增代理/VPN Fake-IP 过滤与物理网卡直连绑定，修复实体屏窗口恢复并为桌面端增量更新补齐一键安装按钮。

1. Windows 安装整合版后打开 PiuLink。要连接别人，在首页输入邀请链接或电脑地址。要让别人连接自己，在首页分享邀请，再核对连接请求中的设备标识。Android 手机、平板和电视可选通用版。
2. 第一次连接建议让两台设备使用同一局域网。在客户端发现或手动添加电脑，按提示在 Host 确认配对。
3. 选择「桌面」或已配置的游戏、应用开始串流。Windows Host 与各客户端均可直接启动，局域网使用无需 PiuLink 账号。
4. 异地使用可手动添加可达地址、使用自己配置的 Tailscale，或在支持的版本上使用 Host 生成的私有邀请。邀请服务用于发现地址和协商直连，目前属实验功能。PiuLink 不提供音视频中转。

在 Android 客户端的「设置 → 触控 → 触控板鼠标速度」可选 0.5× 至 4×。串流中也可从菜单直接调速，选择后立即生效。此设置作用于触控板模式下的单指移动与拖动。

全新 Windows 电脑安装 Host 后，麦克风回传还需要适用的 PiuLink 虚拟麦克风驱动。已有 PiuLink 录音设备的电脑可以在 Android 串流菜单点「开启远端麦克风」、授予录音权限，并在远端会议或录音应用中选择相应的输入。[虚拟麦克风驱动与打包说明](apps/windows-host/audio-driver/README.md)

## 各平台能做什么

| 平台 | 用途与进展 |
| --- | --- |
| Windows Host | 捕获桌面和应用、配对客户端、选择实体或虚拟屏、恢复显示布局。支持配对设备传文件和兼容录音设备上的麦克风回传。 |
| Windows Client | 管理主机、启动桌面与游戏、设置串流画质，提供图形界面和命令行。 |
| Android 手机、平板、电视 | 桌面和游戏串流、键鼠、触控、手柄。手机和平板另有桌面快捷栏、文件互传、麦克风回传和 SSH 终端。 |
| Linux Host / Client | 控制端提供 amd64 和 arm64 的 DEB 及便携压缩包，需另装 Moonlight Qt。Ubuntu 26.04 amd64 被控端也提供 DEB 及压缩包。 |
| macOS | 0.1.32 内置串流接收引擎和直连工具。应用未签名、未公证。macOS 构建机已验证解压后的接收器能启动，个人 Mac 的影音串流尚待实测。 |
| iOS / iPadOS | 0.1.19 提供 ARM64 未签名 IPA，支持 iOS / iPadOS 15 及以上。iPhone 模拟器完成桌面影音和输入验证；真机安装前需自行签名。 |
| HarmonyOS NEXT | 原生客户端 0.1.22 提供 ARM64 / x86_64 未签名 HAP。API 24 模拟器已安装并发现局域网主机。 |

主播目前预算有限，手头没有用于实测的苹果设备。

Windows 主链路和 Android 已有真机串流验证。直连邀请在部分家庭网络上仍会超时；使用已知地址或局域网发现可以独立于邀请服务连接。当前集成引擎标记为开发版本。

## 源码与构建

| 入口 | 内容 |
| --- | --- |
| [Windows 整合版](apps/windows-suite/README.md) · [Windows Host](apps/windows-host/README.md) · [串流引擎](engines/rust/host/README.md) | 主机源码、引擎固定版本及补丁、安装器和验证脚本 |
| [Windows Client](apps/windows-client/README.md) · [命令行](docs/CLI.md) | Windows 控制端、原生播放器、配对与串流命令 |
| [Android](apps/android/README.md) | 随仓库提供的 Android 源码、原生依赖和签名构建入口 |
| [Linux Host](apps/linux-host/README.md) · [Linux Client](apps/linux-client/README.md) · [macOS](apps/macos-client/README.md) · [iPhone](apps/ios-client/README.md) | 平台要求、实现及打包入口 |
| [共享客户端库](packages/client-core/README.md) · [直连传输](engines/rust/tunnel/README.md) · [邀请服务](services/rendezvous) | 主机记录、连接协议、客户端与服务端实现 |

在 Windows 安装 .NET 8 SDK、PowerShell 7 和 Rust 工具链后，从仓库根目录执行：

```powershell
pwsh ./tools/Check-Project.ps1
pwsh ./tools/Check-Project.ps1 -Build -Tests
```

第一条检查项目引用和文档链接，第二条编译并运行现有 .NET 测试。Android 和原生核心、enet 源码已一同收录。详见[开发指南](docs/DEVELOPMENT.md)。

## 许可与发布

PiuLink 自有独立组件按 **PolyForm Noncommercial 1.0.0** 授权，可以按许可进行非商业使用、修改和分享。Moonlight、Sunshine 的衍生程序及其对应源码按 GPLv3 分发，第三方组件沿用各自许可。[各组件的许可范围](LICENSE.md)

在 [GitHub Releases](https://github.com/ATIpiu/PiuLink-Community/releases) 下载版本附件和 `SHA256SUMS`。源码目录、平台版本及发布约定见[源码与 Release 说明](docs/PUBLICATION.md)。
