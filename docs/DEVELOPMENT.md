# 开发与验证

## Windows 与 .NET

从主工程根目录使用 PowerShell 7 和 .NET 8 SDK。解决方案涵盖 Windows Host、Windows / Mac Client、共享库和历史激活服务的项目及测试。

```powershell
pwsh ./tools/Check-Project.ps1
pwsh ./tools/Check-Project.ps1 -Build -Tests
```

也可以单独构建平台项目：

```powershell
dotnet build apps/windows-host/PiuLink.Host.sln -c Release
pwsh ./apps/windows-client/installers/Build-Client.ps1 -Configuration Release -SkipArchive
dotnet build apps/macos-client/src/PiuLink.Mac/PiuLink.Mac.csproj -c Release
dotnet run --project packages/client-core/tests/PiuLink.Client.Core.Tests -c Release
```

根解决方案包含 Windows 专属项目。在 macOS 上直接构建 Mac 客户端项目和共享库。项目验证与安装、部署分开执行。

## Android

Android 工程在本仓库的 `piulink-android/`，串流与直连原生核心全部由 `engines/rust/` 纯 Rust 构建产出 `libmoonlight-core.so`；普通克隆即可取得。见[Android 源码说明](../apps/android/ANDROID_REPOSITORY.md)。

准备 JDK（本项目开发环境使用 21）、Android SDK 36、NDK 27.0.12077973 和 Rust 工具链。在 Android 工程的本地 `local.properties` 中设置 `sdk.dir`，用自己的签名密钥配置发行构建。从主工程根目录运行：

```powershell
cd piulink-android
.\gradlew.bat :app:verifyReleaseSigningConfiguration :app:testNonRootReleaseUnitTest :app:lintNonRootRelease :app:assembleNonRootRelease
```

通用发行包在 `app/build/outputs/apk/nonRoot/release/`。确认应用 ID 为 `labs.atipiu.piulink`，并核对版本名、版本码和签名。

## 官网公告

官网、Android 首页、Windows 控制端首页和被控端概览读取同一个 [官网公告地址](https://atipiu.github.io/PiuLink-Community/announcements.json)。更新 [公告数据文件](../sites/downloads/static/announcements.json) 后随官网下载页部署。发布和撤下公告均通过这个文件完成，客户端在下次读取时同步内容。

`version` 固定为 `1`。`items` 按显示顺序填写，最多显示前 3 项。每项使用纯文本 `title` 和 `body`，上限分别是 100 和 600 个字符。空公告填 `"items": []`，界面会隐藏公告区。总文件上限为 16 KiB。官网下载页本地开发时读取本地的相同文件。

## 平台打包

| 目标 | 入口 |
| --- | --- |
| Windows 集成 Host | [引擎、安装器与验证](../engines/rust/host/README.md) |
| Windows Client | [Windows 客户端](../apps/windows-client/README.md) |
| macOS | [Mac 客户端](../apps/macos-client/README.md) |
| Linux Host / Client | [主机端](../apps/linux-host/README.md) · [客户端](../apps/linux-client/README.md) |
| iPhone | [源码套件与 Xcode](../apps/ios-client/README.md) |

发布附件按组件记录版本、架构、签名、对应源码和 SHA-256，详见[发布约定](PUBLICATION.md)。
