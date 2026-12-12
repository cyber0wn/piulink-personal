# PiuLink iPhone / iPad 控制端 0.1.14

公开预览附带未签名的 ARM64 IPA，适用于 iOS / iPadOS 15 及以上。在设备上安装时需自行签名。尚未在 iPhone 或 iPad 真机上验收。

以固定提交的 [Moonlight iOS](https://github.com/moonlight-stream/moonlight-ios/tree/02dc9780496eeeac6d01c8bbdccb8b6fe71ef28a) 为基础，复用原生发现、证书配对、应用库、视频解码和触控输入。PiuLink 补丁提供独立的 iOS 应用标识、主屏图标、Windows/Linux 配对指引和手动添加主机的错误反馈。首次联调在同一局域网进行。

iOS 控制端静态链接 `PiuLinkCore.xcframework`。Rust 核心负责 RTP 分片丢失恢复、视频帧组装、NAL 解析、RTSP 消息解析和 Opus 声道协商。设备和模拟器构建会检查最终程序中的 Rust 符号。

「设置 → 高级选项」默认优先使用共享 Rust 串流引擎。兼容的 PiuLink 主机经过证书核对后，可通过标准或自定义端口在 IPv4 局域网直连时使用 H.264、HEVC SDR 和立体声。手动关闭此选项或使用其他串流组合时沿用兼容接收路径。

通过自定义端口连接受保护的主机时，可使用带主机标识的邀请链接，或按提示输入主机设置里的完整 64 位标识。iOS 核对主机证书后读取伴随服务端口，用同一端口完成授权及屏幕准备。

配对 Windows 主机后，打开应用库的更多菜单，点「主机手柄」，可选择主机公布的 DualSense（USB/IP）、DualShock 4 或 Xbox 360。也可在串流菜单的输入页修改，下次启动或恢复串流时生效。选择按主机保存。

串流中打开输入页，点「共享本机麦克风」，再从当前主机支持的后端中选择「USB/IP 麦克风」或「主机默认」。iOS 首次使用会询问录音权限。主机确认收到音频后，按钮显示设备名。再次点按、退出串流或将应用移到后台都会停止录音。

触控板可用两指捏合缩放，平行滑动仍用于滚动，直接触控保留系统缩放。应用库的「选择屏幕」会按主机保存选项，主机启用 Windows 超级屏幕时也可选择它。串流菜单中的分辨率和帧率通过重连应用。新画面正常播放后，客户端会为这台主机记住设置。

在安装了 Xcode 和 Rust 的 Mac 上从仓库根目录运行：

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios
python3 apps/ios-client/prepare.py work/piulink-iphone
open work/piulink-iphone/Moonlight.xcodeproj
```

选择 iOS 的 `Moonlight` scheme。模拟器可用以下命令编译。在 iPhone 上运行时，在 Signing & Capabilities 中选择自己的开发团队，使用已注册的 `labs.atipiu.piulink.ios` 或团队可用的开发标识。

```sh
xcodebuild -project work/piulink-iphone/Moonlight.xcodeproj -scheme Moonlight \
  -configuration Debug -sdk iphonesimulator CODE_SIGNING_ALLOWED=NO build
```

源代码和补丁沿用上游 GPL-3.0 许可，第三方组件的许可和固定版本保存在准备好的源码树中。

Add Host 会从链接中识别服务，尝试可达地址，必要时启动 ICE 打洞并用原配对身份校验 Host。可粘贴完整的 [PiuLink 直连邀请](../../docs/rendezvous.md)。
