using System.Net.NetworkInformation;
using Avalonia.Controls;
using Avalonia.Media;
using PiuLink.Client.Core.Networking;
using PiuLink.Client.Core.Streaming;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private TextBox? wakeAddress;
    private TextBlock? wakeStatus;
    private Button? readWakeAddress;
    private Button? saveWakeAddress;
    private Button? sendWakePacket;
    private Guid? wakeHost;

    private Control CreateClientWakeCard()
    {
        wakeAddress = new TextBox { Watermark = "例如 AA:BB:CC:DD:EE:00", MaxLength = 32 };
        wakeStatus = HostHint("");
        readWakeAddress = Action("从已配对主机读取", ReadClientWakeAddressAsync);
        saveWakeAddress = Action("保存地址", SaveClientWakeAddressAsync);
        sendWakePacket = Action("发送唤醒包", WakeSelectedHostAsync);
        return Card("远程唤醒", Label("主机的 MAC 地址", wakeAddress),
            Flow(readWakeAddress, saveWakeAddress, sendWakePacket), wakeStatus);
    }

    private void SyncWakeControls()
    {
        if (wakeAddress == null) return;
        var host = saved.ElementAtOrDefault(hosts.SelectedIndex);
        if (wakeHost != host?.Id)
        {
            wakeHost = host?.Id;
            wakeAddress.Text = host?.MacAddress;
            wakeStatus!.Text = "保存主机地址后，可从同一局域网将唤醒包发给支持远程唤醒的电脑。";
        }
        bool enabled = host != null && loaded && !busy;
        wakeAddress.IsEnabled = readWakeAddress!.IsEnabled = saveWakeAddress!.IsEnabled = enabled;
        sendWakePacket!.IsEnabled = enabled && MacNetworkWake.NormalizeAddress(host?.MacAddress) != null;
    }

    private async Task ReadClientWakeAddressAsync()
    {
        var host = SelectedHost();
        var endpoint = HostEndpoint.Parse(host.Address);
        if (IsTunnelEndpoint(endpoint.Host))
        {
            wakeStatus!.Text = "请在同一局域网用主机的直连地址读取，或手动填写网卡的 MAC 地址。";
            return;
        }
        try
        {
            using var control = await GameStreamSessionControl.ConnectAsync(endpoint, lifetime.Token);
            string? mac = MacNetworkWake.NormalizeAddress(await control.ReadWakeAddressAsync(lifetime.Token));
            if (closed) return;
            if (mac == null)
            {
                wakeStatus!.Text = "主机未返回有效的 MAC 地址。可以从主机的网络设置中复制后手动保存。";
                return;
            }
            wakeAddress!.Text = mac;
            await SaveClientWakeAddressAsync();
        }
        catch (Exception error) when (error is IOException or HttpRequestException or TimeoutException)
        {
            if (!closed) wakeStatus!.Text = $"无法读取 MAC 地址。{error.Message}";
        }
    }

    private async Task SaveClientWakeAddressAsync()
    {
        var host = SelectedHost();
        var text = wakeAddress!.Text;
        var mac = MacNetworkWake.NormalizeAddress(text);
        if (!string.IsNullOrWhiteSpace(text) && mac == null)
        {
            wakeStatus!.Text = "请输入网卡的六字节 MAC 地址。";
            return;
        }
        var next = saved.Select(item => item.Id == host.Id ? item with { MacAddress = mac } : item).ToList();
        await repository.SaveAsync(next, lifetime.Token);
        saved = next;
        wakeAddress.Text = mac;
        wakeStatus!.Text = mac == null ? "已清除保存的 MAC 地址。" : $"已保存 {mac}。";
    }

    private async Task WakeSelectedHostAsync()
    {
        var host = SelectedHost();
        var endpoint = HostEndpoint.Parse(host.Address);
        if (MacNetworkWake.NormalizeAddress(host.MacAddress) is not { } mac)
        {
            wakeStatus!.Text = "请先保存主机网卡的 MAC 地址。";
            return;
        }
        try
        {
            await new WakeOnLanService().SendAsync(endpoint, mac, lifetime.Token);
            wakeStatus!.Text = $"已向「{host.Name}」发送唤醒包。等待电脑恢复后可刷新应用。";
        }
        catch (IOException error)
        {
            wakeStatus!.Text = $"发送唤醒包失败。{error.Message}";
        }
    }

    private Control CreateHostWakeCard()
    {
        var state = HostHint("正在读取网络唤醒设置…");
        var adapters = new SelectableTextBlock { Classes = { "hint" }, TextWrapping = TextWrapping.Wrap };
        var refresh = new Button { Content = "刷新唤醒状态" };
        async Task ReadAsync()
        {
            if (closed || !refresh.IsEnabled) return;
            refresh.IsEnabled = false;
            try
            {
                var rows = MacNetworkWake.ActiveAdapters();
                var enabled = await MacNetworkWake.ReadActiveSettingAsync(lifetime.Token);
                if (closed) return;
                adapters.Text = rows.Length == 0 ? "当前没有可列出的活动 IPv4 网卡。"
                    : string.Join('\n', rows.Select(adapter => $"{adapter.Name} · {adapter.Ip} · {adapter.Mac}"));
                state.Text = enabled switch {
                    true => "当前供电状态已开启网络访问唤醒。",
                    false => "当前供电状态未开启网络访问唤醒。可在 macOS 的「电池」或「节能」设置中调整。",
                    _ => "当前无法确认网络访问唤醒状态。"
                };
            }
            catch (Exception error) when (error is IOException or NetworkInformationException or
                System.ComponentModel.Win32Exception or OperationCanceledException)
            {
                if (!closed) state.Text = "无法读取当前网络唤醒状态。";
            }
            finally
            {
                if (!closed) refresh.IsEnabled = true;
            }
        }
        var card = Card("远程唤醒", state, adapters, refresh);
        card.AttachedToVisualTree += async (_, _) => await ReadAsync();
        refresh.Click += async (_, _) => await ReadAsync();
        return card;
    }
}
