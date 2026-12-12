# PiuLink Windows Client

PiuLink Client is a native Windows viewer/controller for a PiuLink Host. It supports
saved and discovered Hosts, pairing, application launch, embedded interactive streaming, audio,
display selection, codec/bitrate controls, clean disconnect, and abnormal-session recovery.

The Windows suite includes `piulink.exe` for discovery, pairing, streaming,
and automation. See the [Windows CLI guide](../../docs/CLI.md) for usage and examples.

Install through the [Windows suite](../windows-suite/README.md) and open **PiuLink** from Start
or the desktop. The Rust control window shares the saved device list and paired identity with
existing installations. Choose a device to enter its desktop, connect to a published application,
or transfer files. Use **连接设置** for per-device video, audio, and input settings. **允许连接本机**
opens the Host access and invitation panel. **连接设置 → 整合端设置** opens the suite settings for
the local service, diagnostics, and updates.

Choose **连接设置 → 窗口模式** to stream in a movable window, full screen, or borderless full
screen. The connection window shows setup progress, cancellation, and connection errors.
During playback, open **串流控制** in the title bar or press `Ctrl+Alt+Shift+O`.
In full screen, move the pointer to the center of the top edge to open the controls.
The menu controls full screen, minimize, stream audio mute, performance statistics, and the local
cursor in desktop mouse mode. **断开连接** is available in the menu and in the full screen controls. In relative mouse
mode, `Ctrl+Alt+Shift+Z` releases the pointer.

On a compatible paired Host, **分辨率** and **帧率** adjust the active session live. When the Host
advertises desktop modes for the captured screen, **分辨率** updates the captured screen and encoded
video together; otherwise it scales the encoded video while preserving aspect ratio. **切换显示器**
enumerates active capture targets. The menu updates from the Host's confirmed state, and bitrate
choices respect the session's negotiated ceiling. A session started with automatic bitrate can use
a fixed rate temporarily and return to automatic.

Open **文件传输** on a paired device to send files or receive files from the Host. Direct transfers
use mutual TLS with the existing Host pin. A received file is acknowledged after it is saved
under the Windows Downloads folder in `PiuLink`. The same transfer window supports invite routes.

**键盘与鼠标 → 共享文本剪贴板** enables normal copy and paste of newly copied Unicode text
between the Windows client and an updated Windows Host. The choice is saved per Host for the next
connection. Existing contents are left in place at connection time. The text channel closes with
the paired stream and carries up to 32,768 UTF-16 code units per copy.

## Architecture

- `PiuLink.Client.Rust.exe` and `piulink.exe` share device storage, GameStream PIN pairing,
  authenticated launch and resume, and ICE and QUIC invitation routing. The controller window also
  handles paired file transfers, authorization and stream display controls. Both binaries read the
  installed user's existing Moonlight certificate and saved Host pins.
- `PiuLink-Stream-Rust.exe` negotiates encrypted RTSP and ENet, repairs media packets, decodes
  video through Media Foundation, and plays Opus audio through WASAPI. It owns the connection
  window, the stream controls, and the keyboard mapping editor. The controller passes the per-session
  media configuration over inherited stdin. Live control travels through a Windows pipe scoped to
  the same user and checked against the player process.
- The local access and settings panels run in the Rust controller. The installed Host process
  continues to own local service state, authorize incoming requests, and provide language choices.

The source remains GPL-3.0-only. The legacy Qt adapter and its audit fixtures remain under
`engine` for comparison and maintenance of older versions.

## Reproducible build

From the repository root on the pinned Windows/MSVC machine:

```powershell
dotnet build .\apps\windows-client\installers\PiuLink.Client.Setup -c Release
```

The Client MSI under `apps/windows-client/installers/PiuLink.Client.Setup/bin/x64/Release`
is an input to the [Windows suite build](../windows-suite/README.md).

## Legacy receiver verification history

The Qt .35 receiver used an existing Windows pairing against an isolated Rust Host that omitted
30 audio data datagrams. The Rust queue recovered all 30 and reported zero concealment. The
receiver decoded both stereo markers. In the same session, the engine accepted a valid reordered
bitrate command and reported the Host's 4,600 kbps acknowledgement. Duplicate-value and
trailing-comma commands produced no acknowledgement. The Windows package contains the tested
Qt receiver.

The .36 Windows receiver uses the shared Rust video shard index for duplicate
and out-of-order packets, including the placement of recovered data shards.
Rust also controls the initial audio discard and synchronization window.
The release build rendered a paired 720p60 HEVC session. Its audio queue
restored 30 of 30 omitted datagrams, decoded both stereo markers and restored
the Windows audio outputs after disconnect. A separate trace build matched
both deliberately dropped video shards to successful reconstruction and insertion,
including the first frame. This video trial also exercised reordering and duplicates.

The .37 Windows receiver uses the shared Rust ENet wait and disconnect policy,
controller feedback parsing and coalescing, and HDR metadata parser. RustAnything
matched 216 traces of the pinned ENet loop and 120 HDR wire cases. A separate
empty-message test verified that the HDR state and metadata stay valid.
Rust also owns the two startup video deadlines. The paired receiver used the
distinct no-traffic and no-complete-frame exits after 10.07 and 10.00 seconds.

The .38 D3D11VA renderer uses Rust to select the video shader and pack the
color conversion constants. RustAnything matched 13 original C++ traces
including shader choice, matrix bytes, and constant-buffer cache transitions.
In paired HEVC streams, seven grayscale patches
matched the source within one level per channel in the Direct3D backbuffer
for both the fixed Rec.601 limited shader and the generic Rec.709 full shader.
Six additional RGB patches matched within one level on the generic path.
The regular .38 build rendered 720p60 and decoded both stereo test tones.
These color checks read the backbuffer before presentation. Desktop sampling
could not verify the window that owned the sampled screen pixel, and the
physical display's color response remains unverified.

The .39 Windows receiver's Rust bitrate policy distinguishes idle desktop
samples from slow decoding, rendering and network loss. The 45,000 kbps
regression case with sustained decoder overload requests 10,000 kbps. The
policy uses a different Host-confirmed rate when the encoder applies one.
The renderer also retains the pinned diagnostic for an unknown color space.
All 70 portable tests and all 13 RustAnything color cases passed.

On Windows loopback, an existing pairing rendered encrypted HEVC 720p60 at
60.4 FPS. Both stereo markers matched. A second run dropped eight successive
video frames per second for a bounded interval at the sender. Automatic requests
reduced the encoder target from 4,668 to 3,501 to 2,625 kbps, each confirmed by
the Host. Playback recovered to 60.0 FPS after the drops ended. A heavier loss
trial produced only one fresh loss window, so it did not meet the policy's
threshold for a reduction. The 45 Mbps case still needs a test on the affected
Windows receiver.

The .40 receiver counts lost video frames in Rust at the RTP/FEC queue. The
one-second bridge sampler can report confirmed frame gaps and unrecoverable
frames while no decode unit is delivered. An idle receiver with no finalized
frame yields no transport sample. The original connection warning transitions
matched 28 RustAnything traces and 72 portable tests passed.

With the original Windows pairing, routine HEVC 720p60 playback rendered at
60.1 FPS and decoded both stereo markers. A bounded loopback experiment
omitted four of every five frames before sending them. The receiver recorded
successive 80% loss windows while no new decode unit was available. The
encoder acknowledged 4,668 → 2,334 kbps and playback recovered to 59.8 FPS
after delivery resumed. A complete transport outage supplies no loss sample
until another frame arrives. This trial used a diagnostic sender on loopback.

The .41 receiver uses Rust to choose whether an incomplete FEC block should
wait, notify the Host of a predicted loss, deliver complete data directly or
attempt repair. The original C decisions matched in 17 RustAnything cases.
The ordinary receiver rendered paired HEVC 720p60 at 60.1 FPS with both stereo
markers. A receiver with FEC logging and the same Rust policy recovered the
deliberately omitted data shard in frame 1 and observed out-of-order traffic.
The diagnostic sender and receiver ran on loopback.

The .42 receiver selects video frame and FEC-block transitions in Rust. It
rejects stale blocks, advances the active frame or block, and avoids
duplicate reference-invalidation reports. The existing C adapter retains
native packet ownership and callbacks. All 17 RustAnything cases and all 76
portable Rust tests passed. The paired Windows receiver rendered HEVC
720p60 at 60.0 FPS with WGC and 60.1 FPS with Desktop Duplication. Under
injected whole-frame loss it reduced the confirmed encoder target from
4668 to 2334 kbps and returned to 60.4 FPS once the fault ended. These were
isolated loopback sessions.

The .43 receiver can request a bitrate reduction after one fresh sample when
rendering is severely stalled and either video delivery remains substantial
or transport pressure is visible. Normal pressure still needs two samples,
and the Host acknowledgement and cooldown still apply. A 45 Mbps, 1.2 FPS
regression with healthy delivery requested 10 Mbps. Low-FPS idle content did
not request a cut. The Release build rendered 60.1 FPS with stereo in the
paired loopback test, and recovered to 59.9 FPS after the controlled whole-frame
loss ended. The 45 Mbps case used replayed telemetry; the older physical
Windows receiver still needs a LAN retest.

The .44 receiver delegates consecutive frame-drop recovery to the Rust
policy shared with Android. Rust chooses IDR or reference invalidation and
returns the counter and request decisions. C updates the decoder flags,
cleans up the frame buffers and issues the request. All 112 RustAnything
traces matched the pinned Windows C function, including both wait flags at
the 120-drop boundary. The Release build rendered HEVC 720p60 at 60.1 FPS
with both stereo markers in an original-pairing loopback test. A separate
whole-frame loss trial recovered to 60.3 FPS when the fault ended.

The .45 receiver uses the shared Rust policy for modern frame-header
recognition and for advancing IDR and reference-invalidation recovery.
The pinned Windows C path matched all 128 RustAnything traces, including
unknown headers and the original diagnostic. The normal Release client
rendered a real AV1 720p60 stream at 60.1 FPS with the original Windows
pairing and both stereo markers. The separate HEVC loss trial recovered
to 59.94 FPS after the injected fault cleared.

The .46 receiver uses the shared Rust packet sequence policy to reject
stale frames, identify corruption in the 24-bit stream packet sequence,
and detect gaps at the start of a frame. All 3,240 Windows RustAnything
profiles matched the pinned C implementation, including wrap boundaries
and the start flag within a multi-block frame. The original pairing rendered
HEVC at 60.0 FPS with both stereo markers against the rebuilt Rust Host.
The controlled whole-frame loss trial recovered to 59.98 FPS.

The .47 receiver uses the shared Rust final-frame policy to decide when
to reassemble video, wait for an IDR, or recover invalidated references.
The adapter runs at the last packet of a frame. All 128 RustAnything
comparisons matched the pinned C behavior. The normal Windows Release
receiver used its original pairing to render HEVC at 60.1 FPS with stereo
audio. A separate trial with complete frames deliberately omitted lowered
the live bitrate from 4,668 to 2,334 kbps and recovered to 59.64 FPS.

The .48 receiver shares Android's Rust decode-unit admission policy. If
the queue has stopped accepting frames, the adapter releases the unqueued
decode unit and its NAL buffers without publishing frame completion. The
existing keyframe arrival signal remains tied to the media received on the
wire. Direct decoder submission and queue-overflow recovery keep their
pinned behavior. RustAnything matched six pinned direct, accepted and
overflow cases. Two separate rejected-admission cases verified the
ownership correction. All 88 portable Rust tests passed.

Two original-pairing HEVC 720p60 streams carried stereo from the secondary
SDR output and returned the Host to idle. The first video packet arrived
1.86 and 2.02 seconds after process start, including 42 and 56 milliseconds
for RTSP in those trials. These were direct Qt loopback sessions and
exclude display preparation in the WPF client. A controlled whole-frame
loss trial reduced the encoder from 4,668 to 2,334 kbps and recovered to
60.10 FPS after delivery resumed.

The Windows launcher waits concurrently for the engine's control pipe
and child-process exit. A failed engine now reports its exit code as soon
as it exits. The regression helper exited after a 650 ms delay and the
launcher reported it in 701 ms. The helper also exercised a connected
pipe and cancellation while waiting for a missing pipe.

The .49 receiver logs monotonic startup landmarks on the Windows
application launch path. Two Release streams reached app selection in
the same measured millisecond as starting the app-list wait with the
original paired profile. Host discovery took 187 and 189 ms. There were
214 and 227 ms between app selection and session initialization, and
initialization took 328 and 341 ms. Host launch HTTP took 16 ms in both
trials and RTSP took 42 and 57 ms. The first video packet arrived after
1.975 and 1.773 seconds from process start. These were direct Qt
loopback trials with existing display leases.

The .50 receiver activates its streaming page immediately after finding
the requested app. In two trials with the same original pairing, that
step took 10 and 7 ms, down from 214 and 227 ms. The first video packet
arrived in 1.808 and 1.628 seconds from process start. Both HEVC streams
rendered at approximately 60 FPS and decoded both stereo markers.
The application's full WPF preflight and latency to another computer over
LAN were outside these loopback measurements.

The .51 receiver keeps the configured automatic bitrate ceiling separate
from its startup budget. In the paired 1440p60 LAN-balanced loopback test,
both revisions started RTSP with a 10 Mbps budget and the Host confirmed
a 6.008 Mbps encoder target after audio and FEC. The .50 receiver reported
a 10 Mbps ceiling and rendered at 60.2 FPS. The .51 receiver reported
the configured 45 Mbps ceiling and rendered at 60.5 FPS. Delivered video
stayed below the recovery threshold in these sessions. Portable Rust
tests exercised the rate increase after 15 healthy windows and the
subsequent emergency reduction under poor delivery and low rendered FPS.

The .52 receiver uses the shared Rust classifier for authenticated ACK,
HDR, asynchronous feedback and termination messages. The native receiver
still invokes its existing callbacks and owns the ENet connection. Two
original-pairing Release loopback streams rendered HEVC at 60.9 and
60.1 FPS, decoded both stereo markers, and confirmed a 4600 kbps
encoder adjustment on the Host. The secure Host rejected requests without
display preparation and returned to idle after each trial.

The .53 receiver moves the Qt stream's 60-second delivered-video history
from C++ to Rust. RustAnything matched all eight original Windows traces
(299 samples), and seven monotonic traces also matched the Android Java
implementation. Rust keeps the existing lower-quartile calculation and
starts a fresh history for each stream. The WPF overlay reads the Rust
result from the engine telemetry, with a local history for older engines.

The Windows adaptive bitrate policy now uses Android's backoff after a
failed increase and its longer recovery window at 200 ms RTT or above.
If rendering stalls after the Host confirms an increase, the client can
request a reduction immediately. A failed increase adds ten clean windows
before the next probe, up to forty extra windows. On a healthy low-latency
path the first probe still follows fifteen clean windows. The Rust tests
covered a 45 Mbps ceiling, a 10 Mbps startup budget, and a collapse to 1.2 FPS
after a confirmed increase.

Three paired 1440p60 HEVC loopback trials rendered at 60.5 FPS with a 45 Mbps
automatic ceiling and at 60.1 and 60.0 FPS with 10 and 45 Mbps manual targets.
The automatic session requested a 10 Mbps RTSP budget and the Host confirmed
6.008 Mbps after accounting for audio and FEC. All 46 telemetry samples matched
the Rust throughput history. The Rust parser accepts the version 1 commands
sent by WPF, and the Host confirmed both manual rates and all three
content-adaptive-off commands. These trials used the local Windows receiver.

The .54 receiver uses the Android Rust policy for periodic loss and FEC
feedback, keyframe requests, and reference invalidation. RustAnything matched
134 traces from the pinned Windows C path. Two original-pairing HEVC streams
rendered at 60.1 and 60.0 FPS and decoded both stereo markers. Under injected
frame loss, the receiver sent both keyframe and reference-invalidation requests,
confirmed a lower bitrate with the Host, and returned to 59.8 FPS. These were
isolated loopback tests.

## Physical-host smoke test

On Windows the saved-host filter and connection dialog identify the local Host by the UUID
in the installed engine's state. Rust uses the current user's `PiuLink/RustHost/state.json`
under LocalAppData. The older bundled engine uses `engine/config/sunshine_state.json`.
In a paired Windows Sandbox with suite 0.2.185.77 and Client 0.2.95, the installed DLL missed
the local invite in both entry points. The corrected DLL recognized it in both and accepted
a different host UUID as remote even with a loopback forwarding address. The check called
the WPF application's history and resolve methods with cancellation before network access.
The Host process and pairing state remained intact. Run the isolated state-selection tests
with `--local-host-identity` and the paired guest check with `--installed-local-invite` on
`PiuLink.Client.Ui.Tests`.

The E2E utility uses the same protocol classes as the installed client. The pairing command starts
the protocol request before asking the Host companion to approve the same PIN.

```powershell
.\apps\windows-client\native-engine\Build-NativeEngine.ps1
dotnet run --project .\apps\windows-client\tests\PiuLink.Native.E2E -c Release -- pair HOST
dotnet run --project .\apps\windows-client\tests\PiuLink.Native.E2E -c Release -- apps HOST
dotnet run --project .\apps\windows-client\tests\PiuLink.Native.E2E -c Release -- dllrun HOST Desktop
```

The diagnostic utility exercises the in-process native DLL. The WPF Client
launches the packaged Qt receiver through `MoonlightQtCommandService`.
