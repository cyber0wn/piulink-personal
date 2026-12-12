using Avalonia;
using Avalonia.Controls;
using Avalonia.Platform.Storage;
using Avalonia.Media;
using PiuLink.Client.Core.Networking;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private Button? sendToHost;
    private Button? sendFolderToHost;

    private async Task OpenClientFileSender(bool directory = false)
    {
        var host = SelectedHost();
        var invite = ActiveInviteLink(host);
        var endpoint = await ResolveHostAsync(host, lifetime.Token);
        var route = invite != null && IsTunnelEndpoint(endpoint.Host)
            ? await PairedFileSender.GetInviteRouteAsync(endpoint, invite, lifetime.Token)
            : null;
        string target = route == null ? endpoint.MoonlightTarget : $"{host.Name}（P2P）";
        Task<PairedFileSender> Connect(CancellationToken token) => route == null
            ? PairedFileSender.ConnectAsync(endpoint, Environment.MachineName, token)
            : route.ConnectAsync(Environment.MachineName, token);
        string itemName = directory ? "文件夹" : "文件";
        if (directory)
        {
            if (!MacDirectoryTransfer.IsAvailable) throw new IOException("此安装版本缺少文件夹传输组件。");
            status.Text = "正在确认主机支持文件夹接收…";
            using var capabilities = await Connect(lifetime.Token);
            if (!capabilities.SupportsDirectoryTransfer) throw new IOException("所选主机尚未开放文件夹接收。");
        }
        status.Text = $"请选择要发送的{itemName}。";
        IReadOnlyList<IStorageItem> selectedFiles = directory
            ? await StorageProvider.OpenFolderPickerAsync(new FolderPickerOpenOptions {
                Title = "选择要发送的文件夹", AllowMultiple = true
            })
            : await StorageProvider.OpenFilePickerAsync(new FilePickerOpenOptions {
                Title = "选择要发送的文件", AllowMultiple = true
            });
        if (selectedFiles.Count == 0)
        {
            status.Text = $"已取消选择{itemName}。";
            await LocalLog.WriteAsync("Client file picker cancelled.");
            return;
        }
        string[] paths;
        try
        {
            paths = selectedFiles.Select(file => file.TryGetLocalPath() ??
                throw new IOException($"请先把{itemName}保存到 Mac，再发送。")).ToArray();
        }
        finally
        {
            foreach (var file in selectedFiles) file.Dispose();
        }

        var detail = new TextBlock {
            Classes = { "hint" }, TextWrapping = TextWrapping.Wrap,
            Text = $"已选择 {paths.Length} 个{itemName}。确认后将使用已有配对发送到 {target}，并等待对方的保存回执。"
        };
        var progress = new ProgressBar { Minimum = 0, Maximum = 1, IsVisible = false };
        var start = new Button { Content = "确认发送", Classes = { "connect" } };
        var localNetworkSettings = new Button { Content = "打开本地网络设置", IsVisible = false };
        var cancel = new Button { Content = "关闭" };
        var window = new Window {
            Title = $"发送{itemName}到 {host.Name}", Width = 480, MinWidth = 350, SizeToContent = SizeToContent.Height,
            WindowStartupLocation = WindowStartupLocation.CenterOwner,
            Content = new StackPanel {
                Margin = new Thickness(22), Spacing = 12,
                Children = { Card(host.Name, detail, progress, Flow(start, localNetworkSettings, cancel)) }
            }
        };
        CancellationTokenSource? operation = null;
        int confirmed = 0;
        bool attempted = false;
        void SetTransferStatus(string message) => status.Text = detail.Text = message;
        void StopOrClose()
        {
            if (operation == null) window.Close();
            else operation.Cancel();
        }
        cancel.Click += (_, _) => StopOrClose();
        localNetworkSettings.Click += async (_, _) => await Launcher.LaunchUriAsync(LocalNetworkSettings);
        window.Closing += (_, eventArgs) =>
        {
            if (operation == null) return;
            eventArgs.Cancel = true;
            operation.Cancel();
        };
        start.Click += async (_, _) =>
        {
            if (operation != null || confirmed == paths.Length) return;
            using var current = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token);
            operation = current;
            attempted = true;
            start.IsEnabled = false;
            localNetworkSettings.IsVisible = false;
            cancel.Content = "停止发送";
            SetTransferStatus("已确认发送，正在验证已有配对…");
            string phase = "pairing";
            bool reportProgress = true;
            try
            {
                await LocalLog.WriteAsync($"Client file transfer confirmed; {paths.Length - confirmed} pending.");
                using var sender = await Connect(current.Token);
                if (directory && !sender.SupportsDirectoryTransfer) throw new IOException("所选主机尚未开放文件夹接收。");
                for (; confirmed < paths.Length; confirmed++)
                {
                    string path = paths[confirmed];
                    string filename = Path.GetFileName(Path.TrimEndingDirectorySeparator(path));
                    int number = confirmed + 1;
                    phase = "transfer";
                    detail.Text = directory ? $"正在准备文件夹 {number}/{paths.Length} · {filename}"
                        : $"正在打开文件并建立传输 {number}/{paths.Length} · {filename}";
                    progress.Value = 0;
                    progress.IsVisible = true;
                    var transferProgress = new Progress<(long Sent, long Total)>(bytes =>
                    {
                        if (!reportProgress || operation != current || confirmed + 1 != number) return;
                        progress.Value = bytes.Total == 0 ? 1 : (double)bytes.Sent / bytes.Total;
                        if (bytes.Sent == bytes.Total)
                        {
                            phase = "receipt";
                            detail.Text = $"等待对方确认保存 {number}/{paths.Length} · {filename}";
                        }
                        else detail.Text = $"正在发送{itemName} {number}/{paths.Length} · {filename}";
                    });
                    if (directory)
                        await sender.SendDirectoryAsync(path, MacDirectoryTransfer.PackAsync, transferProgress, current.Token);
                    else
                        await sender.SendAsync(path, transferProgress, current.Token);
                }
                SetTransferStatus($"对方已确认保存全部 {paths.Length} 个{itemName}。");
                await LocalLog.WriteAsync($"Client file transfer completed; {confirmed}/{paths.Length} saved.");
            }
            catch (OperationCanceledException)
            {
                reportProgress = false;
                string reason = current.IsCancellationRequested ? "已停止发送。" : phase switch
                {
                    "pairing" => "验证配对超时。",
                    "receipt" => "等待保存回执超时。",
                    _ => "文件传输超时。"
                };
                SetTransferStatus($"{reason} 已确认保存 {confirmed}/{paths.Length} 个{itemName}。");
                if (!current.IsCancellationRequested)
                    await LocalLog.WriteAsync($"Client file transfer timed out ({phase}); {confirmed}/{paths.Length} saved.");
            }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException or HttpRequestException or
                System.Net.Sockets.SocketException or System.Security.Authentication.AuthenticationException or TimeoutException)
            {
                reportProgress = false;
                bool routeError = route == null && OperatingSystem.IsMacOS() && IsNetworkRouteError(error);
                localNetworkSettings.IsVisible = routeError;
                bool localReadError = phase == "transfer" &&
                    error is FileNotFoundException or DirectoryNotFoundException or UnauthorizedAccessException or EndOfStreamException;
                string reason = routeError ? LocalNetworkGuidance : localReadError
                    ? $"请检查{itemName}是否已下载、仍在原位置且可读取。" : error.Message;
                string stage = localReadError ? $"无法读取本机{itemName}。" : phase switch
                {
                    "pairing" => "主机配对验证未完成。",
                    "receipt" => "未收到保存回执。",
                    _ => "文件传输未完成。"
                };
                SetTransferStatus($"{stage} 已确认保存 {confirmed}/{paths.Length} 个{itemName}。\n{reason}");
                var failure = error.GetBaseException();
                string category = failure is System.Net.Sockets.SocketException socket
                    ? socket.SocketErrorCode.ToString()
                    : failure.GetType().Name;
                await LocalLog.WriteAsync($"Client file transfer failed ({phase}, {category}); {confirmed}/{paths.Length} saved.");
            }
            finally
            {
                operation = null;
                progress.IsVisible = false;
                cancel.Content = "关闭";
                start.Content = $"重试待确认{itemName}";
                start.IsVisible = start.IsEnabled = confirmed < paths.Length;
            }
        };
        await ShowMatteDialogAsync(window);
        if (!attempted)
        {
            status.Text = $"已取消{itemName}发送。";
            await LocalLog.WriteAsync("Client file transfer confirmation cancelled.");
        }
    }
}
