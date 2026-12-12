using System.Globalization;
using Avalonia.Controls;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private (Control View, Action<bool> Sync) CreateHostPortCard(MacHostRuntime host, Action refreshAddresses)
    {
        var input = new TextBox { Watermark = "48989", MaxLength = 5 };
        var save = new Button { Content = "保存串流端口", Classes = { "host-compact", "connect" } };
        var reset = new Button { Content = "恢复默认端口", Classes = { "host-compact" } };
        var family = HostHint(string.Empty);
        var feedback = HostHint(string.Empty);
        Avalonia.Automation.AutomationProperties.SetLiveSetting(feedback, Avalonia.Automation.AutomationLiveSetting.Polite);
        bool locked = false;
        bool saving = false;
        int shownPort = 0;

        void Refresh()
        {
            int port = host.HttpPort;
            if (shownPort != port)
            {
                shownPort = port;
                input.Text = port.ToString(CultureInfo.InvariantCulture);
                family.Text = $"HTTPS {MacHostPortConfig.Https(port)} · RTSP {MacHostPortConfig.Rtsp(port)} · " +
                    $"设备授权 {MacHostPortConfig.CompanionPort} · 文件接收 {MacHostPortConfig.FileTransferPort}";
            }
            input.IsEnabled = save.IsEnabled = reset.IsEnabled = !locked && !saving;
            if (locked && !saving && string.IsNullOrEmpty(feedback.Text))
                feedback.Text = "停止主机后可更改串流端口。";
            else if (!locked && feedback.Text == "停止主机后可更改串流端口。")
                feedback.Text = string.Empty;
        }

        async Task UpdateAsync(int? port)
        {
            if (closed || locked || saving) return;
            saving = true;
            Refresh();
            try
            {
                await host.SaveHttpPortAsync(port, lifetime.Token);
                if (closed) return;
                shownPort = 0;
                refreshAddresses();
                feedback.Text = $"已保存端口 {host.HttpPort}。下次启动主机时生效。";
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException or InvalidOperationException)
            {
                if (!closed) feedback.Text = $"无法保存端口：{error.Message}";
            }
            finally
            {
                saving = false;
                if (!closed) Refresh();
            }
        }

        save.Click += async (_, _) =>
        {
            if (!MacHostPortConfig.TryParse(input.Text?.Trim(), out int port))
            {
                feedback.Text = $"请输入 {MacHostPortConfig.MinimumHttpPort} 至 {MacHostPortConfig.MaximumHttpPort} 之间的端口，并避开设备授权和文件服务使用的端口。";
                return;
            }
            await UpdateAsync(port);
        };
        reset.Click += async (_, _) => await UpdateAsync(null);
        Refresh();
        return (HostCard("串流端口", Label("GameStream HTTP 端口", input), family, Flow(save, reset), feedback),
            blocked => { locked = blocked; Refresh(); });
    }
}
