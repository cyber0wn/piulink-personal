# 为 PiuLink 贡献代码

Android、Windows Host、Windows Client 和鸿蒙的 Rust 开发以 `ATIpiu/PiuLink-Community` 的 `main` 为共同基线。开工前更新 `origin/main`，各任务从同一提交建立分支和工作树，PR 合回 `main`。查旧功能分支时，先比较 `origin/main...<分支>`，再移植仍需要的提交。

| 任务 | 代码与构建入口 |
| --- | --- |
| Android | `piulink-android/` 和 `engines/rust/integration/android/`。用 Gradle 的 `nonRootRelease` 验证 JNI 和 Rust 静态库集成。见[Android 源码说明](apps/android/ANDROID_REPOSITORY.md)。 |
| Windows Host | `engines/rust/host/`。构建 Rust 服务与串流程序，暂存引擎后通过 `PiuLinkRustEngineDirectory` 选择 Rust 运行时并组装 Windows 套件。见[Host 构建说明](engines/rust/host/README.md)。 |
| Windows Client | `apps/windows-client/` 和 `engines/rust/integration/portable/`。用 `Build-Engine.ps1` 验证 Qt 客户端实际链接 Rust 接收端。见[Windows Client 构建说明](apps/windows-client/README.md)。 |
| 鸿蒙 | `apps/harmony-client/` 和 `engines/rust/integration/portable/`。从固定上游提交构建 API 26 HAP，再在 x86_64 模拟器连接实际 Host 验证。见[鸿蒙构建与验收](apps/harmony-client/README.md)。 |

并行修改涉及 `engines/rust/integration/wire/`、C ABI 或双方协议时，由同一工作树提交共享改动，相关端基于该提交验证。PR 记录受影响的平台和实际通过的检查。涉及串流行为时，验收覆盖已配对设备的首帧、音频、输入、断开和重连。见[Rust 迁移与验证](docs/rust-stream-migration.md)。

旧版本可在[历史分支](https://github.com/ATIpiu/PiuLink-Community/tree/history/pre-rust-main-20261127)查阅。
