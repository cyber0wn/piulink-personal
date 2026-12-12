using Avalonia.Controls;
using Avalonia.Threading;
using PiuLink.Client.Core.Networking;
using PiuLink.Client.Core.Streaming;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private readonly StackPanel linuxMicPanel = new() { Spacing = 6, IsVisible = false };
    private readonly Button linuxMicButton = new() { Content = "共享本机麦克风" };
    private readonly TextBlock linuxMicDetail = new() { TextWrapping = Avalonia.Media.TextWrapping.Wrap };
    private LinuxMicrophoneSession? linuxMicrophone;

    private StackPanel CreateLinuxMicrophonePanel()
    {
        linuxMicPanel.Children.Add(linuxMicButton);
        linuxMicPanel.Children.Add(linuxMicDetail);
        linuxMicButton.Click += (_, _) => linuxMicrophone?.Toggle();
        return linuxMicPanel;
    }

    private sealed class LinuxMicrophoneSession : IAsyncDisposable
    {
        private readonly MainWindow owner;
        private readonly HostCompanionClient companion;
        private readonly GameStreamSessionControl? control;
        private readonly string lease;
        private readonly string microphoneBackend;
        private readonly CancellationTokenSource lifetime;
        private CancellationTokenSource? recording;
        private Task captureTask = Task.CompletedTask;

        internal LinuxMicrophoneSession(MainWindow owner, HostCompanionClient companion, GameStreamSessionControl? control,
            string lease, bool bundledReceiver, string microphoneBackend)
        {
            this.owner = owner;
            this.companion = companion;
            this.control = control;
            this.lease = lease;
            this.microphoneBackend = microphoneBackend;
            lifetime = CancellationTokenSource.CreateLinkedTokenSource(owner.lifetime.Token);
            owner.linuxMicrophone = this;
            owner.linuxMicPanel.IsVisible = true;
            var unavailable = !bundledReceiver ? "麦克风回传需要随包的 PiuLink 接收引擎。"
                : !HostCompanionClient.LinuxMicrophoneCaptureAvailable ? "本机缺少 /usr/bin/parec。请安装 pulseaudio-utils。"
                : control is null || string.IsNullOrEmpty(lease) ? "本次串流没有可用的已配对主机会话。"
                : null;
            SetState("共享本机麦克风", unavailable ?? "点击后将使用系统默认输入，发送至当前主机。", unavailable is null);
        }

        private void SetState(string label, string detail, bool enabled)
        {
            if (owner.linuxMicrophone != this) return;
            owner.linuxMicButton.Content = label;
            owner.linuxMicButton.IsEnabled = enabled;
            owner.linuxMicDetail.Text = detail;
        }

        internal void Toggle()
        {
            if (recording is { } active)
            {
                SetState("正在停止", "正在关闭本机录音。", false);
                active.Cancel();
                return;
            }
            if (control is null || lifetime.IsCancellationRequested) return;
            recording = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token);
            SetState("停止共享麦克风", "正在确认当前主机会话的虚拟输入。", true);
            captureTask = CaptureAsync(control, recording);
        }

        private async Task CaptureAsync(GameStreamSessionControl peer, CancellationTokenSource capture)
        {
            string finalDetail = "麦克风已停止共享。";
            try
            {
                using var probe = CancellationTokenSource.CreateLinkedTokenSource(capture.Token);
                probe.CancelAfter(TimeSpan.FromSeconds(5));
                if (!await companion.SupportsMicrophoneAsync(peer, lease, probe.Token, microphoneBackend))
                    throw new IOException("主机尚未为本次串流启用虚拟麦克风。启用后可以重试。");
                SetState("停止共享麦克风", "等待主机确认收到本机音频。", true);
                await companion.StreamLinuxMicrophoneAsync(peer, lease, device => Dispatcher.UIThread.Post(() =>
                {
                    if (recording == capture && !capture.IsCancellationRequested)
                        SetState("停止共享麦克风", $"主机已收到本机音频 · {device}", true);
                }), capture.Token, microphoneBackend);
            }
            catch (Exception) when (capture.IsCancellationRequested) { }
            catch (Exception e) { finalDetail = e is OperationCanceledException ? "主机没有及时确认麦克风。" : e.Message; }
            finally
            {
                recording = null;
                capture.Dispose();
                SetState("共享本机麦克风", finalDetail, true);
            }
        }

        public async ValueTask DisposeAsync()
        {
            if (owner.linuxMicrophone == this)
            {
                owner.linuxMicrophone = null;
                owner.linuxMicPanel.IsVisible = false;
            }
            lifetime.Cancel();
            await captureTask;
            lifetime.Dispose();
        }
    }
}
