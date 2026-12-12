# PiuLink 鸿蒙原生控制端

首次用 IP 连接启用了设备授权的电脑，请核对主机首页的标识，再由电脑主人确认。也可以粘贴含有可达本地地址的 PiuLink 邀请。旧版主机仍使用 PIN 配对。等待审批超时后，可以输入连接密码继续，也可以再次请求审批。将演示邀请粘贴到添加电脑页面，即可在浏览器打开演示。

在「设置 → 手柄」打开「主机模拟 DualSense（USB/IP）」。下一次启动或恢复串流时，控制端会向已配对且公布 `ds5` 能力的 Windows 主机请求该模式。

要分享麦克风，在「设置 → 音频」打开「Windows USB/IP 麦克风」，再启动或恢复串流。每次分享时，从串流菜单手动开启并授予系统录音权限。主机确认接收到音频后，菜单显示实际录音设备名。再次点击可停止分享，也会在断线时停止。关闭该设置后可继续使用现有的 Foundation Opus 模式。

公开预览 HAP 使用 API 26 编译，包含 ARM64 与 x86_64 原生库。该包已在 API 24 模拟器安装、打开首页并发现在线 Windows 主机。实体设备需自行签名，真机串流待验收。

从仓库根目录准备源码（Git Bash 或 Linux）：

```sh
rustup target add aarch64-unknown-linux-ohos x86_64-unknown-linux-ohos
git clone https://github.com/AlkaidLab/moonlight-harmony.git work/piulink-harmony
git -C work/piulink-harmony checkout --detach f9aabcc9d44234d7b9abd5927af855952aaa4283
git -C work/piulink-harmony submodule update --init --recursive
(cd work/piulink-harmony && bash ../../apps/harmony-client/prepare.sh)
```

原生库构建目标包含 arm64-v8a 和 x86_64。GitHub 构建产物用于开发验证，模拟器测试结果见下文，零售设备签名与实机验收待完成。第三方源码及许可证保留在固定提交中，补丁遵循上游 GPL-3.0。

## 2026-12-02 Rust Host 串流验证

在 Pura 90 Pro x86_64 模拟器（HarmonyOS 6.1.1，API 24）上，API 26 构建的 0.1.16 候选 HAP 覆盖安装后保留了配对。使用安装版 Windows Rust Host 验证设备授权、应用列表和加密 RTSP。模拟器解码出 1920×1080 H.264 首帧，依次呈现 Windows 测试窗口的红、绿、蓝色块，并解码播放了非静音测试信号。同一客户端进程断开后重新连接，再次解码出 1920×1080 首帧。退出桌面后 Host 的活动串流数为零。

首次授权在 HUKS 返回密钥不存在时生成设备密钥。启动和重连沿用配对证书的 Base64 编解码辅助函数，并从原生核心取得加密 RTSP 参数。此次模拟器候选 HAP 的 SHA-256 为 `297e8f57360974b2bcd6f6d329a960091b78ebe7e8cd108e2953f820c3681a3b`。

0.1.7 使用 Rust 依据播放设备的回调间隔调整音频缓冲裁剪，适配集中到来的播放请求。API 24 模拟器的测试音、重复连接和欠载数据见[鸿蒙音频验证](../../docs/harmony-audio-playout-2026-11-27.md)。视频及跨平台原生库验证见[跨端串流核心验证](../../docs/rust-client-core-2026-11-27.md)。

## 2026-11-27 模拟器验证

在 DevEco Studio 6.1.1.460 的 Pura 90 Pro x86_64 手机模拟器（HarmonyOS 6.1.1，API 24）上，通过局域网连接实际 Windows PiuLink Host。HAP 0.1.0 完成首次 PIN 配对并读取两个应用。覆盖安装 0.1.1 后保留配对，在 H.264 下打开桌面。720p 的连续三个画面显示测试窗口的计数递增，Windows 收到触控板点击和键盘字符。在 1080p、60 FPS 配置下，解码器记录到 1920×1080 首帧，音频渲染器启动。另一次 4K、60 FPS 配置的会话记录到 3840×2160 首帧。上述结果未测量持续帧率或音质。

断开连接后可恢复桌面会话，退出游戏后 Host 的活动串流数和应用 ID 均为零。13 个设置分组均已展开并回读内容，测试覆盖视频自适应码率和音频兼容模式的打开与恢复。运行 test-settings.py 前需在该型号的竖屏模拟器打开设置并折叠所有分组。通过 --hdc、--target 和 --output 指定调试工具、模拟器连接与结果 JSON。另用 HarmonyOS 6.0.1（API 21）手机模拟器对 0.1.1 执行扩展回归，13 个分组均能打开，25 个开关逐一切换、回读并恢复。部分设置依赖实物，其开关回读仅证明客户端状态发生了变化。

在被控 Windows 电脑本机同时运行模拟器时，默认 Direct3D 路径多次导致模拟器进程退出。一次崩溃转储的故障模块为 d3d11.dll。只对 Emulator.exe 使用 Windows WARP 后可重复连接和接收画面。本次 x86 镜像报告 H.264 可解码，HEVC 和 AV1 不可用。ARM 真机硬解、HDR、实体手柄、USB 振动、麦克风回传和多声道效果均待对应设备验证。


设置中的「关于 → 检查更新」通过 GitHub 获取官方 HAP。下载时复用可读取的已安装 HAP 或本机缓存，也可以选择旧 HAP。下载后显示实际安装包流量与复用量，并可在系统文件选择器中保存。实体设备安装时需沿用原签名。
