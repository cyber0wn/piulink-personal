using Avalonia.Controls;
using Avalonia.Media;
using Avalonia.Platform.Storage;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private (Control View, Action<bool, bool> Sync) CreateHostDiagnosticsCard(MacHostRuntime host)
    {
        var summary = HostHint("检查串流入口、活动屏幕和主机服务。");
        var rows = new StackPanel { Spacing = 6 };
        var feedback = HostHint(string.Empty);
        var check = new Button { Content = "检查本机连接" };
        var export = new Button { Content = "导出报告", IsEnabled = false };
        var deviceFooter = HostHint($"本机环境：{PiuLink.Diagnostics.DiagnosticUpload.CollectDeviceSummary()}");
        var content = new StackPanel { Spacing = 10, Children = { summary, rows, Flow(check, export), feedback, deviceFooter } };
        var view = new Expander { Header = "本机连接诊断", Content = content };
        Avalonia.Automation.AutomationProperties.SetLiveSetting(summary,
            Avalonia.Automation.AutomationLiveSetting.Polite);
        bool checking = false;
        bool changing = false;
        bool exporting = false;
        bool? running = null;
        int revision = 0;
        string? report = null;

        void UpdateButtons()
        {
            check.IsEnabled = !checking && !changing;
            export.IsEnabled = !checking && !exporting && report is not null;
        }

        void Sync(bool hostRunning, bool hostChanging)
        {
            if ((hostChanging && !changing) || (running.HasValue && running.Value != hostRunning))
            {
                ++revision;
                report = null;
                rows.Children.Clear();
                feedback.Text = string.Empty;
                summary.Text = hostChanging ? "等待主机状态更新。" : "主机状态已变化，请重新检查。";
            }
            if (!hostChanging && changing && !checking)
                summary.Text = "检查串流入口、活动屏幕和主机服务。";
            running = hostRunning;
            changing = hostChanging;
            UpdateButtons();
        }

        void Show(MacHostLocalDiagnostics result)
        {
            string engine = !result.IsAvailable ? "缺少串流主机或采集组件" : result.IsRunning ? "已启动" : "已停止";
            string connection = result.Connection switch
            {
                MacHostLocalConnection.Ready => "已核对当前 Rust Host 的服务信息",
                MacHostLocalConnection.NotRunning => "请先启动主机",
                MacHostLocalConnection.Refused => "端口未监听。请查看主机日志",
                MacHostLocalConnection.TimedOut => "本机服务未及时响应",
                MacHostLocalConnection.InvalidResponse => "端口返回了无效的串流服务信息",
                MacHostLocalConnection.WrongIdentity => "端口上的服务与当前主机身份不符",
                MacHostLocalConnection.HostChanged => "主机状态已变化，请重新检查",
                MacHostLocalConnection.StatusUnavailable => "端口已有串流服务响应。当前主机身份未确认",
                _ => "无法访问本机服务"
            };
            string displays = result.ActiveDisplays switch
            {
                0 => "无活动屏幕。解锁或点亮显示器后可重新检查",
                int count => $"检测到 {count} 块活动屏幕",
                null => "无法读取屏幕状态"
            };
            bool streamReady = result.Connection == MacHostLocalConnection.Ready && result.AdminReady == true &&
                result.CompanionReady == true && result.ActiveDisplays > 0;
            summary.Text = !streamReady ? "本机串流尚未就绪，请查看以下检查结果。" : result.ScreenCaptureAllowed switch
            {
                false => "主机已响应。串流出画仍需屏幕录制授权。",
                null => "主机已响应。尚未确认屏幕录制权限。",
                true => result.InputAllowed switch
                {
                    true => "本机串流已就绪，远程键鼠已获授权。",
                    false => "本机串流已就绪。远程键鼠仍需辅助功能授权。",
                    null => "本机串流已就绪。尚未确认远程键鼠权限。"
                }
            };

            static string Describe(bool? value, string yes, string no) => value switch
            {
                true => yes,
                false => no,
                null => "未确认"
            };
            string[] details =
            [
                $"设备 · {PiuLink.Diagnostics.DiagnosticUpload.CollectDeviceSummary()}",
                $"Rust 主机 · {engine}",
                $"串流入口 TCP {host.HttpPort} · {connection}",
                $"活动屏幕 · {displays}",
                $"屏幕采集 · {Describe(result.ScreenCaptureAllowed, "屏幕录制已授权", "需要屏幕录制授权")}",
                $"主机管理 · {Describe(result.AdminReady, "已响应", "未响应")}",
                $"设备授权与屏幕 TCP 48011 · {Describe(result.CompanionReady, "已监听", "未监听")} · {Describe(result.DeviceAccess, "设备授权已启用", "设备授权未启用")}",
                $"局域网发现 · {Describe(result.Discovery, "已向系统登记", "未登记")}",
                $"文件接收 · {Describe(result.FileTransferReady, "已监听", "未监听")}",
                $"远程键鼠 · {Describe(result.InputAllowed, "辅助功能已授权", "需要辅助功能授权")}",
                $"HEVC · {Describe(result.Hevc, "检测到编码支持", "未检测到编码支持")}"
            ];
            rows.Children.Clear();
            foreach (var detail in details)
                rows.Children.Add(new TextBlock { Text = detail, TextWrapping = TextWrapping.Wrap });
            report = string.Join(Environment.NewLine, new[] { "PiuLink macOS 主机连接诊断", summary.Text }.Concat(details));
        }

        check.Click += async (_, _) =>
        {
            if (checking || changing || closed) return;
            checking = true;
            report = null;
            rows.Children.Clear();
            summary.Text = "正在检查本机连接…";
            feedback.Text = string.Empty;
            UpdateButtons();
            int startedAt = revision;
            try
            {
                var result = await host.CheckLocalDiagnosticsAsync(lifetime.Token);
                if (!closed && !changing && startedAt == revision) Show(result);
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception error) when (error is IOException or InvalidOperationException or TimeoutException)
            {
                if (!closed && !changing && startedAt == revision) summary.Text = "无法完成检查。请查看主机日志后重试。";
            }
            finally
            {
                checking = false;
                if (!closed) UpdateButtons();
            }
        };
        export.Click += async (_, _) =>
        {
            if (report is not { } text || exporting || closed) return;
            exporting = true;
            UpdateButtons();
            try
            {
                using var file = await StorageProvider.SaveFilePickerAsync(new FilePickerSaveOptions
                {
                    Title = "导出本机连接诊断",
                    SuggestedFileName = "PiuLink-Host-diagnostics.txt",
                    DefaultExtension = "txt",
                    ShowOverwritePrompt = true
                });
                if (file is null || closed) return;
                await using var stream = await file.OpenWriteAsync();
                if (stream.CanSeek) stream.SetLength(0);
                await using var writer = new StreamWriter(stream);
                await writer.WriteLineAsync(text.AsMemory(), lifetime.Token);
                await writer.FlushAsync(lifetime.Token);
                if (!closed && report == text) feedback.Text = "已导出检查结果。";
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception error) when (error is IOException or InvalidOperationException or UnauthorizedAccessException)
            {
                if (!closed && report == text) feedback.Text = "无法导出检查结果。";
            }
            finally
            {
                exporting = false;
                if (!closed) UpdateButtons();
            }
        };
        return (view, Sync);
    }
}
