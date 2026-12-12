# Rust streaming core migration

## 当前迁移范围

当前并行迁移 Windows Host、Windows Client 和 Android Client 的串流内核。沿用系统 SDK、编解码库和原生界面。Windows Host 通过常规 PiuLink 套件验收，升级、重启后用原配对的 Windows 客户端和平板连接。验收时核对 Sunshine 安装、服务及进程均已移除。

每次迁移记录原调用点、正常构建入口实际执行的 Rust 路径和验证结果。使用 RustAnything 回放原实现行为，并在对应设备验证首帧、持续画面与音频、输入、断开和重连。Windows Client 的自动码率还需在真实局域网复测低帧率时的降码率、恢复与手动档位。Android 使用正式签名的 `nonRootRelease`，升级时保留现有数据和配对。

### 早期 Windows Host 迁移基线

下表记录了第一个独立进程阶段。后续 Windows Host 的功能级进展和实播证据见 [Rust Host 说明](../engines/rust/host/README.md)。

| Windows 功能 | 已有证据 | 独立 Host 还需验证 |
|---|---|---|
| 发现、配对和应用列表 | 独立 Rust 进程完成 PIN 配对、持久化证书和双向 TLS 应用列表读取。测试客户端显式固定了核对过的 Host 证书。 | 日常客户端自动保存主机证书，通过原配对打开完整应用列表 |
| 启动和恢复会话 | 独立 Rust Host 已用 Windows 原配对完成启动、加密 RTSP 和 H.264 回环实播。在 Sunshine 服务停止、旧引擎进程为零时，安装版客户端窗口四次呈现与源桌面一致的黑白色块。 | 恢复已有会话（当前 /resume 返回 503） |
| 画面、声音和输入 | 独立 Host 已实测双声道系统声音、加密 Opus 5/10 ms 分包和 Windows F15 键按下、抬起。 | 鼠标、手柄、音频设备热切换及长时间串流 |
| 运行中切换和退出 | 混合引擎已有分辨率切换及重连记录。 | 切显示器、分辨率和码率，验证异常断开、编码器释放、显示恢复和重新连接 |
| 套件与升级 | 独立程序可单独编译。 | 从普通套件安装、升级和重启，沿用用户的主机身份与旧配对，完成上述实播 |

### Windows 应用 ID

Windows 混合引擎列出与启动应用使用的 ID、以及独立进程的 Desktop ID，均由 `engines/rust/integration/wire/app_id.rs` 生成。混合引擎继续检查 PNG 并提供图像摘要，Rust 负责原始 ID 和发生冲突时使用的索引后缀 ID。可用 `python engines/rust/tests/application_ids.py <piulink_nvenc_rate.dll>` 直接与标准 CRC-32 进行 6,192 次比较。

在 Windows 原生客户端上，独立进程配对后的 Desktop ID 为 958645192。混合引擎读取同一主机身份后，通过双向 TLS 返回了同一个 Desktop ID，带自定义图像且同名的两个测试应用分别返回 861536212 和 683767022。AVC 和 HEVC 各启动一次 Desktop，两次均收到音频包，且四次源桌面灰度变化均在解码帧中出现。该轮验证的混合引擎 EXE SHA-256 为 `423bf138dd7109d7983a933029df67d42ca704510bccc9559115000e0536eeae`。

## Scope

PiuLink owns the streaming protocol, packet queues and reassembly, session and rate control, and the dispatch of capture, encode, decode and presentation. System APIs, codec libraries and native UI remain dependencies. A port is complete when its normal packaged entry point calls the Rust implementation and preserves interoperability, recovery and teardown.

## 2026-11-29 receiver integration

The portable receiver now uses the same Rust Annex B parser for H.264 and HEVC as the Android wire library. The C adapter passes packet spans and hands ranges to Moonlight's existing buffer owner. The Harmony renderer can retain HEVC prefix SEIs. Its IDR dispatch looks past retained SEIs for a VPS without consuming those bytes. The Android archive retains the two prior entry points used by the checked-in JNI sources.

| Receiver | Build entry | Evidence for this change | Open verification |
| --- | --- | --- | --- |
| Windows | `apps/windows-client/engine/Build-Engine.ps1`, qmake and `portable/qt.py` | Built staged Qt EXE. Isolated candidate Host and receiver paired, listed Desktop and streamed H.264 and HEVC over loopback on the Windows GPU. Both runs logged the first Rust reference slice and audio packet. The SDL player on the second monitor reproduced three changes of the source patch on the primary display. | WAN and concurrent sessions |
| Linux | `apps/linux-client/build-engine.py`, qmake and `portable/qt.py` | 12,000 differential packets passed on physical x86-64 Linux with the Linux pin. In an Ubuntu 26.04 Xvfb test, the Qt receiver reproduced three source colors twice. Its HEVC request negotiated AVC, confirmed by the receiver. | HEVC negotiation and physical display playback |
| macOS | `apps/macos-client/installers/Build-Mac.ps1` and `build-engine.py` on macOS | Two Apple Rust archives built. The fixed Qt revision's C parser matched 12,000 differential packets on Windows. The Mac build embeds the universal helper and checks its symbols per architecture. | Xcode/Qt final link, packaged application and device playback |
| iOS | `apps/ios-client/prepare.py` and `portable/apple.py` | Three target archives built. 12,000 differential packets matched the pinned C parser on Windows. | Xcode final link, iPhone playback. The shared Xcode project's tvOS target still uses its C fallback. |
| HarmonyOS | `apps/harmony-client/prepare.sh` and `rust-core.cmake` | Three OHOS Rust targets built. ARM64 and x86-64 full native shared libraries linked using the SDK and included the new depacketizer. 24,000 packets matched with the HEVC metadata capability both enabled and disabled. | New HAP, device rendering and HDR output |
| Android | `piulink-android/app/build.gradle`, checked-in JNI and `integration/android` | Built the normal Rust wire archive for all four Android ABIs. The ARM64 archive linked into a native test program on M367FC and matched 24,000 reference packets across both metadata modes. The installed app still uses the default policy at the old ABI. | End-to-end tablet session with this exact candidate Host |

The two Windows runs used the `ac0c9f6` Host. The SHA-256 of its EXE was `ea0efdca482274c6220b921eebe2844eb0f43593ba2bc3e3e7a700f72317942f`. The client EXE SHA-256 was `0731a0885e1d5ebc8e294c009ad581859863df9a861e83ba4f3028ff1eeed51d`. Both receivers sampled `e04030`, `3090e0` and `23bc57` in that order. Both clients logged 400 ms to first video packet. This timestamp measures packet receipt after the receiver starts waiting.

### Reproducing the packet comparison

Start with the unmodified `src/VideoDepacketizer.c` of the common library pinned by the target. On Linux, run the following from this repository in a shell with Rust, Python 3 and a C compiler. The generator extracts the original C functions and selects the HEVC metadata capability when present in the source.

```sh
out=$(mktemp -d)
rustc --edition 2021 --crate-type cdylib -O engines/rust/integration/wire/annexb.rs -o "$out/libnal.so"
python3 engines/rust/tests/annexb_reference.py "$PINNED_COMMON/src/VideoDepacketizer.c" "$out/check.c"
cc -O2 -Werror "$out/check.c" -L"$out" -lnal -o "$out/check"
LD_LIBRARY_PATH="$out" "$out/check"
cargo test --locked --manifest-path engines/rust/integration/portable/Cargo.toml
cargo test --locked --manifest-path engines/rust/integration/wire/Cargo.toml
```

Each target compares the leading offset, IDR decision, fragment offsets and ends, reference ownership and next-prefix behavior. The corpus covers three- and four-byte start codes, truncated prefixes and two consecutive prefix SEIs before VPS/SPS/PPS. Some platforms pin identical code and run identical inputs.

## Versioned video frame headers

The portable receiver reads the frame type, actual header size, host latency and final packet length in Rust. Legacy clients can use the fields already present in a partial header. The strict Android ABI continues to reject a truncated header and preserves the caller's output on failure. Pyrowave keeps its separate dispatch.

Generate a C comparison with `engines/rust/tests/frame_header_reference.py` and each target's original `VideoDepacketizer.c`. Link the generated comparison against `wire/video_header.rs` compiled as a cdylib, with `integration/portable` on the C include path. Each of the five pinned receiver inputs matched 44,928 cases, including versions either side of every length change. M367FC also ran the 44,928-case ARM64 comparison. The Windows receiver subsequently decoded the four measured source markers in both AVC and HEVC while paired to the Rust FEC sender.

## Host video FEC block assembly

The integrated Windows sender calls Rust to determine the shard counts and wire percentage, keep complete data shards in the encoded frame, pad the final shard and generate the parity shards. The UDP sender owns the buffers until transmission completes. Platform capture, the encoder and socket I/O still run through their existing adapters.

On November 29 the Windows candidate (EXE SHA-256 `92255ce4f1acd0d365c21313966f8409e94f52665ea8449fd74cdf9da6b19873`) captured a 3840 × 2160 DXGI desktop on the physical GPU. Two separately PIN-paired runs negotiated NVENC AVC and HEVC. Each sent 10 data shards and 2 parity shards in the first block. A native Qt receiver sampled the four successive gray levels in software-decoded frames. For source levels 37, 171, 83 and 221, AVC yielded 37, 171, 82 and 221. HEVC yielded 36, 170, 82 and 221. Both runs received audio packets.

A separate diagnostic sender dropped the first data shard of frame 1 before UDP transmission. In separate AVC and HEVC sessions, the receiver's recovery log and its successful decoder output both identified frame 1. All four subsequent gray levels matched in both sessions. This was a single-shard recovery trial on Windows loopback. Test instrumentation was confined to the diagnostic binaries.

The Ubuntu 26.04 x86-64 suite now packages a source-built sender and its assets. In a test of the extracted DEB, the normal Host script launched the packaged binary (SHA-256 `db97a20403de1548c1272faf4b7f6bf0669d250136ea8fa9eecd170f70e184fe`) with a copy of the existing test pairing. On two separate Xvfb desktops, the native receiver negotiated AVC and HEVC from the X11 software sender. The first blocks contained 1 data + 2 parity shards for AVC and 4 + 2 for HEVC. For both codecs, source colors `e04030`, `3090e0`, `23bc57` yielded `df402e`, `2e90de`, `21bd56` on the receiving desktop. Both sessions disconnected. The test DEB was built privately with the existing suite version and X11 test configuration.

On the physical Ubuntu 26.10 dual-V100 machine, the same packaged sender and receiver paired with a fresh PIN in an isolated loopback profile. They negotiated AVC and HEVC separately at 720p/30 and displayed the three colors as `e0412f`, `2f90de` and `22bc57` in both runs. The sender logged 2 data + 2 parity shards (AVC) and 1 + 2 (HEVC). These trials used Xvfb and software encoding and decoding. They establish operation on the physical machine and do not measure NVENC performance.

### Distance to an independent Host

The initial integrated Windows candidate link response listed 44 Sunshine C/C++ translation units from its own `src` tree (24 top level, 15 Windows platform and 5 NVENC). Of those, 25 were rebuilt from the PiuLink overlay. The Linux candidate Ninja link rule also listed 44 application C/C++ units, counting the generated stream adapter. Translation units vary in size and responsibility and may call substantial Rust code.

An independent Host must own the process and authenticated host protocol, the path from capture and encoding to encrypted packet delivery, and session resources through disconnect, recovery and reconnect. It must also work through the installed Windows and Linux launchers with existing PiuLink pairing state and client features. Capture SDKs, codec libraries and native UI are external interfaces under this migration's scope.

## Remaining ownership

- `main` includes the standalone Rust Host and its Windows service. The compatibility audit and real Windows and Android acceptance still track the remaining original Host behavior.
- Linux suite Host uses Rust video FEC assembly. Its Sunshine capture, encoder, packetization, session and socket paths still need migration. The older standalone distribution can still use the upstream AppImage.
- Desktop, Apple and Harmony receivers still use C for portions of frame lifecycle, queue ownership, timing, transport and disconnect/recovery. Android already has additional Rust modules for those paths. They must be compared against each client's pinned behavior before reuse.
- Android still has JNI/native session and MediaCodec integration. Rust ownership of lifecycle, retries and packet delivery must be checked against the signed app's build, including reconnect tests.
- The browser desktop path uses a separate WebRTC transport. Audit the project's capture, signaling and media decisions at its entry point. Browser APIs and external WebRTC implementation remain platform dependencies.

## Android receiver audio packet delivery

The Rust wire library handles the normalized RTP sequence, the Opus payload and its CBC IV, and packet-loss concealment through the existing audio callbacks. The C adapter supplies the current session fields, invokes the codec callbacks and reports diagnostics.

RustAnything compared nine scenarios against the pinned C path. Sequential clear packets, gaps, sequence wrap, loss placeholders, valid ciphertext, invalid padding and short ciphertext matched. The two remaining cases intentionally reject header-only or shorter packets before generating a sample or modifying the sequence. Rust wire tests also cover an oversized packet. The `nonRootRelease` native build linked the Rust function for ARM64, ARMv7, x86 and x86-64. Playback of this exact revision in a signed app on the physical tablet remains open.

## Android video FEC reconstruction

Rust decides whether to wait for shards, predict loss, complete from received data, or attempt repair. The C adapter retains packet allocation and buffer ownership. RustAnything matched all 12 pinned policy traces, including out-of-order arrivals, extra validation parity and older server generations. The `nonRootRelease` native build linked the decision function for all four ABIs. The physical tablet still needs a formally signed candidate.

Rust also selects the RTP frame and FEC block transition. It rejects stale blocks, advances into new frames or blocks, skips frames with missing blocks, and deduplicates speculative loss reports. The C adapter still applies the changes to native buffers and forwards notifications. All 12 transition traces matched the pinned C path, and both Rust functions linked into the four Android ABI builds.

The next Android step moves speculative reference-frame invalidation mode into Rust. It excludes reconstructed packets from reorder detection, preserves the original strict five-minute boundary before resuming speculation, and backs off when a frame completes after a speculative loss report. All 12 RustAnything traces matched the pinned C policy and all 74 wire tests passed. The 0.3.316 (336) `nonRootRelease` native build linked both functions for all four ABIs. A standalone probe linked to the generated ARM64 wire archive matched all 12 traces on M367FC.

Android's depacketizer now uses Rust to choose between waiting for an IDR and recovering reference frames after a drop. At the 120th consecutive drop it resets the counter and requests an IDR. The C adapter preserves both wait flags when the original sets both, drops the queued buffer and forwards the resulting callbacks. RustAnything compared the extracted original `dropFrameState` and `notifyFrameLost` against the generated adapter across 108 traces. All matched, including both wait flags, the counter, frame progression and callbacks. The same C bridge and the compiled 0.3.317 (337) ARM64 wire archive reproduced all 108 traces in a standalone probe on the M367FC tablet. The four-ABI native build and all 76 wire tests passed. The .316 and .317 APKs failed signature verification. Signed app playback of these revisions remains open.

The Android depacketizer also delegates modern frame-header recognition and the resulting IDR and reference-invalidation flag changes to Rust. The existing parser and C adapter retain the incoming header, logging, debug assertion and decoder callback. RustAnything ran 512 comparisons from the extracted C block against the generated adapter. The cases included unknown headers, both codec classes, existing wait flags, old servers and short headers. The same exact C adapter linked against the 0.3.318 (338) ARM64 wire archive matched all 512 traces on M367FC. The four-ABI native build and all 78 wire tests passed. The .318 APK is unsigned and full app playback still requires a formally signed candidate.

The Android depacketizer now uses Rust to drop stale frames, detect corruption in the 24-bit stream sequence, and identify forward frame gaps. The native adapter still reads the packet fields, owns the buffers, applies state changes, and forwards the existing recovery callbacks. RustAnything ran the extracted pinned C sequence block and the generated adapter across 480 cases. These include packet and frame number wrap, corrupted continuations, start-of-frame exceptions, and the precedence of the three decisions. The same C adapter linked to the .319 ARM64 archive matched all 480 traces on M367FC. The four-ABI build, 80 wire tests and `assembleNonRootRelease` for 0.3.319 (339) passed. The normal package ID is `labs.atipiu.piulink`. The generated APK is unsigned and the tablet app remains on its formally signed baseline.

The depacketizer delegates final-frame acceptance to Rust at the last packet
of each frame. The gate preserves IDR priority over reference invalidation,
delays the IDR request until a complete candidate frame arrives, and keeps
an in-flight IDR when a pending drop would discard it. Native C applies the
returned actions, retains ownership of NAL data, and invokes the existing
callbacks. RustAnything matched 256 traces from the exact original C block
against the current adapter, including non-final packets, frame-number
overflow and the pending-drop branches. The same adapter linked to the
0.3.320 (340) ARM64 archive matched all 256 on M367FC. All four native ABI
builds, 82 wire tests and `assembleNonRootRelease` passed. The APK remains
unsigned and the installed tablet app remains 0.3.314.

Rust now classifies native decode-unit queue admission as accepted,
overflowed, interrupted or rejected. Only successful admission transfers
ownership to the queue. When a draining or stopped queue refuses a frame,
the native bridge releases the decode unit and its NAL buffers once and
does not publish the frame as complete. Overflow still clears the queue
and requests an IDR. Direct decoder submission takes its existing path.

RustAnything matched 48 traces of the pinned C reassembly and cleanup
functions. Sixteen separate interrupted or unknown status cases verify the
intentional ownership correction. The same C bridge linked to the
0.3.321 (341) ARM64 archive matched all 64 results on the M367FC tablet.
All 84 wire tests and the four-ABI `assembleNonRootRelease` build passed.
The tablet app remains on signed 0.3.314. This candidate APK is unsigned.

## Android automatic startup bitrate

Android's production `AutoBitrateManager` now calls Rust through JNI to
choose the initial bandwidth budget and the temporary VPN invitation
handshake cap. Android still supplies the route, metered status, bearer
estimate and tuning preference. The negotiated budget continues to seed
the in-session bitrate controller.

On M367FC, an ART probe called the production JNI wrapper linked to the
0.3.322 ARM64 archive. It matched the pinned Java startup and handshake
rules across 5,760 inputs, including 60 and 120 FPS, unknown and metered
routes, bearer estimates, VPN invitations and integer boundaries.
RustAnything matched 28 Java subprocess fixtures, and all 86 wire tests
passed. The 0.3.322 (342) `nonRootRelease` APK built for all four ABIs with
application ID `labs.atipiu.piulink`. It is unsigned, and full app playback
on the physical tablet remains pending.

Android's per-session adaptive feedback also runs through Rust. It uses
the Host-confirmed encoder rate, estimates queue delay against the
session's own RTT baseline, and preserves Android's loss, cooldown,
quality-hold and probing behavior. The Java session owns the feedback
state's lifetime. Its JNI call serializes updates to that state.

An ART probe on M367FC compared 15,360 observations with the pinned Java
feedback controller using the production JNI adapter linked to the
0.3.323 ARM64 Rust archive. All recommendations matched, including 184
reductions and 234 increases. The cases included sparse loss, a quiet
desktop, sustained VPN delay, high stable RTT, and resumed traffic.
RustAnything also matched seven exact-Java state trajectories, totaling
275 observations. All 91 Rust wire tests and the Android Java tests
passed. The universal `nonRootRelease` 0.3.323 (343) APK built with the
normal `labs.atipiu.piulink` application ID and all four native ABIs.
Its signing verification still requires a formally signed APK.

## Android RTSP offer and legacy ENet exchange

Android 0.3.327 (347) shares the Rust SDP offer generator and legacy RTSP
ENet exchange with the Windows Client. The Android offer preserves its
existing codec and HDR negotiation. Android's ENet library still provides
the socket transport. RustAnything matched 83 original C SDP outputs
byte for byte and 30 legacy transaction outcomes. The ARM64 build also
passed real IPv4 and IPv6 ENet loopback tests.

The signed four-ABI nonRootRelease APK upgraded M367FC in place.
The saved host card rendered the Windows desktop twice in 1.207 and
2.208 seconds with Sunshine absent and the installed Rust service running.
A third stream rendered all eight grayscale levels in both orders.
Each disconnect returned the Host to idle. Playback against a physical
legacy GameStream Host is still pending.

## Android RTP packet list ownership

Android 0.3.328 (348) runs RTP packet insertion, FEC data staging,
parity release and ordered decoder delivery in Rust. The native codec
bridge still allocates packet buffers and submits them to the decoder.
RustAnything matched the original C steps in 79 cases covering reordering,
sequence wrap, missing shards, FEC recovery, multiple blocks and abort cleanup.

The signed four-ABI package upgraded M367FC using its existing app data.
The saved Host card reached first frame in 1.364 and 2.674 seconds.
A third connection verified eight gray levels in both directions.
All three used the installed Rust Host with no Sunshine service or
process and returned to idle after disconnecting.

## Android input sender and IME

Android 0.3.330 (350) runs the input sender loop in Rust. Rust owns input
dispatch, mouse and controller pacing, controller and pen coalescing,
motion packet encoding, reliable gyroscope reset, and text ordering.
The native adapter still owns queue storage, clocks, mutexes and
encrypted delivery. Java explicitly encodes text as UTF-8 before JNI.

RustAnything matched 59 traces from the original C worker, including
stop, send failure, and packet-holder cleanup. Two additional tests cover
rejection of malformed text. The actual Java wrapper and native bridge
matched six UTF-8 byte sequences. The 101 wire tests and 128 Android unit
tests passed. The signed universal nonRootRelease built all four ABIs.

M367FC upgraded in place and its installed APK matched the candidate.
The original paired host card rendered in 1.276 and 1.892 seconds in two
input trials. Both sessions delivered touch press and release, swipe,
and F8 to a Windows test window. In a separate session the tablet's
system IME sent 😂 and 好 to a Windows text field. The Rust Host stayed
on the installed Windows version and returned to idle after each run.
Real pen and controller devices still need to exercise this exact
candidate. The Android producer entry points, input storage and native
transport worker lifecycle remain part of the client migration.

Android 0.3.331 (351) also uses Rust to accumulate pending relative and
absolute pointer motion, keep the virtual pointer position, coalesce
controller motion, and finish legacy wheel batches. The same state
feeds the production sender loop. The checks matched 55 original
producer traces and repeated all 59 original sender traces. They
cover queue-full and allocation failures, retrying pending
reports, and modern and legacy host modes.

The formally signed package upgraded M367FC with the original pairing.
Two streams reached first frame in 1.240 and 0.933 seconds. In each,
the Windows test window received the tablet's taps, swipes, and F8. Both
streams returned the installed Host to idle. This exact revision's
controller motion and legacy wheel cases were exercised by replay.
The same signed build also forwarded the tablet IME's 好 and 😂 to
a Windows text field. Eight grayscale levels remained distinct in
both chart orders on the tablet. All 128 Android unit tests passed.

## Android connection admission

Android 0.3.332 (352) performs the public connection preflight in Rust
before its existing Rust stage runner. The new path validates decoder
and audio settings, parses the legacy server version, aligns transport
packets, normalizes odd video heights and applies the old AVC reference
frame rule. Rust also decides when to notify the app and how to unwind
a failed start. The Android adapter retains the NDK and network calls.

RustAnything matched 70 traces from the complete pinned C connection
flow. Three extra assertions cover missing version information,
address allocation failure and negative packet sizes. All 102 wire
tests passed and the new entry points linked for all four Android ABIs.
The formally signed APK upgraded M367FC in place with the saved
pairing. Two connections reached the first frame in 1.230 and 0.968
seconds. Both sent touch, swipe and F8 to the Windows test window and
returned the Host to idle on disconnect.

An additional USB ADB trial on the same signed build reached first frame
in 1.303 seconds. All eight gray levels remained distinct in both chart
orders, and disconnect returned the Host to idle.

## Android control receive and dispatch

Android 0.3.333 (353) runs the ENet control receive loop in Rust. Rust
decides when to poll, drain on disconnect, validate and release a
packet, and dispatch encoder acknowledgements, HDR metadata, input
feedback and termination. The native adapter retains ENet, locks, the
AES implementation and callback queue storage.

RustAnything matched 65 traces with the pinned C receive loop. Two
additional rejection checks covered truncated termination and malformed
decrypted payloads, including release and continued reception. All 102
wire tests passed. The signed nonRootRelease linked the Rust entry point
on all four Android ABIs and upgraded the physical M367FC tablet in place.

The existing pairing opened the desktop three times, with first frame
times of 1.237, 3.498 and 0.988 seconds. The third trial displayed all
eight gray levels in both orders, with the same measured levels as
0.3.332. The installed Windows Rust Host returned to idle after each
disconnect. Per-message ACK, HDR and termination edge cases were verified
by replay. Control send, start, stop and the asynchronous callback queue
remain native.

## Android 0.3.342 control delivery and upgrade

The signed nonRootRelease candidate at `9b4fa74` includes the Rust control
shutdown and ENet send wait. Its package ID is `labs.atipiu.piulink`, version
code 362. The APK's four ABIs each call the Rust functions from the actual
native sender and shutdown paths. The emulator upgraded from 0.3.340 using
the same signing certificate and reached the home activity in 1.346 seconds.
The physical M367FC kept the published 0.3.341 application.

The development client includes the connection, announcement, keyboard and
display controls from published 0.3.341. Its manifest and 311 resources match
that version. Four of 213 Java files differ to retain the Rust decoder, JNI
and adaptive bitrate integration. All 129 regular unit tests and two new UI
tests passed. The separate legacy handset audit had the same ten passes and
nine failures on both the official baseline and the candidate.

The pinned C shutdown and send paths matched 24 and 51 differential traces,
respectively. Using the production sender and ENet on the tablet, the emulator
received and authenticated all four test records over Wi-Fi. This independent
native test covered controls only. See the
[wire 模块](../engines/rust/integration/wire/android_control_send.rs).

## Networked Windows Sandbox and Android 0.3.342

Before replacing the isolated suite 0.2.185.79 guest, the backup check verified
18 encrypted Host and client identity and configuration files. The rebuilt
guest restored the same Host certificate and original Qt pairing. The installed
Windows client (Qt revision 61) reconnected without enrolling again, displayed
two desktop color changes at about 30 FPS, and released the Host to authenticated
idle in 420 ms. The physical Windows installation remained in use separately.

On the first Android attempt, the client reported an incomplete display selection
response. When the unused lease expired, Windows rejected a redundant
SetDisplayConfig call with error 87. Replaying the restore with the installed
management assembly reproduced the error on the Sandbox RDP display. The saved
and active layout, targets and DPI already matched. Commit `9a8193f` skips the
display write for an exact, nonpersistent, nonexclusive restore. Starting the
repaired companion recovered the original faulted transaction without deleting
the journal. A later instrumented run received an HTTP 200 selection response
and completed launch, then ended at RTSP control SETUP. The cause of the earlier
intermittent transport failures is still open.

The signed Android APK then completed two consecutive desktop connections from
the same card on an x86_64 emulator. Both used the installed standalone Rust
streaming service and the final management DLL built from the `.79` sources
with the display recovery fix. Each launch received one-time approval. The
guest's desktop changed color during each stream, and Android screenshot
samples tracked the changes. All 441 central samples matched the purple marker
in both sessions. A separate authenticated Host query returned zero streams and
zero running applications after each disconnect.

| Measurement | First desktop | Reconnected desktop |
| --- | ---: | ---: |
| Android connection stage start to rendered first frame | 2.042 s | 2.067 s |
| RTSP negotiation | 26 ms | 27 ms |
| Disconnect tap to Android app library | 157 ms | 178 ms |
| Disconnect tap to Host public free state and no running app | 622 ms | 411 ms |

Card tap to first frame, including time awaiting the test operator's approval,
was at most 13.236 s and 13.433 s. These timings cover the emulator-to-Sandbox
route. The physical M367FC kept its installed 0.3.341 app during this test.

## Android 0.3.342 on the physical M367FC

The owner profile upgraded in place from the signed 0.3.341 (361) to 0.3.342
(362). The signer matched the previous app, and the installed APK matched the
tested release byte for byte. The tablet connected to the repaired .79 Sandbox
twice over Wi-Fi. A temporary bridge carried the GameStream TCP and UDP traffic
over one TCP connection to reach the isolated guest. Both launches used the
same QA card and the normal Host approval flow.

| Measured on the tablet | First desktop | Paired reconnect |
| --- | ---: | ---: |
| Android desktop connection start to displayed first frame | 2.029 s | 1.735 s |
| RTSP negotiation | 60 ms | 60 ms |
| Disconnect tap to app library | 167 ms | 151 ms |
| Disconnect tap to Host public idle state | 507 ms | 415 ms |

The hardware HEVC decoder rendered 1520 × 822 video. After the first decoder
reporting window, the two runs produced 6,904 frames in 115.075 s and 3,901
frames in 65.040 s, respectively. The decoder reported zero drops in these
full windows. Each session's initial five-second window reported one drop.
These samples cover the changing desktop markers on this test path.

The tablet tracked green to purple, then purple to green after the reconnect.
After conversion from Display P3 to sRGB, all 441 screenshot samples per marker
fell within the test tolerance of 35 levels per channel. The green and purple
medians differed from their source by at most one level per channel. During a
normal touchpad swipe on the tablet, Windows
recorded eight cursor updates moving right 66 pixels and up 75 pixels. The
authenticated Host state returned to zero streams and zero running apps after
each disconnect.
