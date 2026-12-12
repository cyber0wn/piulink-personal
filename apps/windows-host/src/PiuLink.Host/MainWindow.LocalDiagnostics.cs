using System.IO;
using System.Net;
using System.Net.Http;
using System.Net.Sockets;
using System.Text.Json;
using PiuLink.Host.Core.Diagnostics;
using PiuLink.Host.Core.Models;
using PiuLink.Host.Services;
using Brush = System.Windows.Media.Brush;

namespace PiuLink.Host;

public partial class MainWindow
{
    private sealed record LocalCheck(string Name, string Status, string Detail, ComponentState State, bool Required = true)
    {
        public bool Blocks => Required && State is ComponentState.NeedsAttention or ComponentState.Missing;
    }

    private sealed record LocalCheckRow(string Name, string Status, string Detail, Brush Color);
    private IReadOnlyList<LocalCheck> _localChecks = [];

    private async Task<LocalCheck[]> CheckLocalHostAsync(Task<HostSnapshot> hostSnapshot)
    {
        var streamTask = LocalStreamingProbe.CheckAsync();
        var controlTask = CheckLocalControlAsync();
        var recoveryTask = Task.Run(CheckDisplayRecovery);
        var snapshot = await hostSnapshot;
        var service = snapshot.Sunshine;
        var waitingForSunshine = service.Summary == SunshineProbe.IndependentSunshine;
        var serviceCheck = new LocalCheck("Windows 服务",
            service.IsReady ? "已运行" : "需处理",
            service.State switch
            {
                ComponentState.Ready => UiText(service.Summary),
                ComponentState.Missing => "找不到串流引擎。请运行 Windows 整合安装包进行修复。",
                ComponentState.Installed => "已找到引擎，但 Windows 服务未注册。请运行整合安装包进行修复。",
                _ when waitingForSunshine => "PiuLink Host 已安装。独立 Sunshine 仍可使用共享串流端口。停用或卸载独立 Sunshine 后，PiuLink 会自动尝试启动串流引擎。",
                _ => "串流服务已安装。请在 Windows「服务」中检查启动状态。"
            }, service.IsReady ? ComponentState.Ready : ComponentState.NeedsAttention);

        var streaming = await streamTask;
        var streamCheck = new LocalCheck($"串流入口 · TCP {LocalStreamingProbe.Port}",
            waitingForSunshine ? "等待 Sunshine" : streaming == LocalStreamingResponse.Ready ? "已响应" : "需处理",
            waitingForSunshine ? "独立 Sunshine 可能正在响应这个端口。" : streaming switch
            {
                LocalStreamingResponse.Ready => "本机串流引擎已返回有效的服务信息。",
                LocalStreamingResponse.NoListener => "本机端口没有监听。请查看运行日志中的引擎启动错误。",
                LocalStreamingResponse.TimedOut => "本机引擎未在 3 秒内响应。请查看运行日志。",
                LocalStreamingResponse.UnexpectedResponse => "端口有响应，但内容不符合串流协议。请检查端口占用和引擎安装。",
                _ => "无法访问本机串流入口。请查看运行日志。"
            }, !waitingForSunshine && streaming == LocalStreamingResponse.Ready ? ComponentState.Ready : ComponentState.NeedsAttention);

        var companion = new LocalCheck($"屏幕与设备授权 · TCP {DisplayCompanionServer.Port}",
            _displayCompanion.IsListening ? "已监听" : "需处理",
            _displayCompanion.IsListening ? "当前 PiuLink Host 已启动屏幕和设备授权监听。"
                : _displayCompanion.StartFailure == SocketError.AddressAlreadyInUse
                    ? "端口已被占用。请检查是否启动了另一个 PiuLink Host 或有其他程序正在使用此端口。"
                    : "当前 Host 未成功启动监听。请查看运行日志中的启动信息。",
            _displayCompanion.IsListening ? ComponentState.Ready : ComponentState.NeedsAttention);
        return [serviceCheck, streamCheck, companion, await controlTask, await recoveryTask, CheckPublicDirect()];
    }

    private LocalCheck CheckPublicDirect()
    {
        const string name = "公网直连";
        if (_deviceAccess?.PublicEnabled == false)
            return new(name, "未开启", "可用同网地址连接。异地使用前，请在「允许连接本机」中开启公网直连。", ComponentState.Unknown, Required: false);
        if (!_inviteAddressRegistered || !_invitePunchRegistered)
            return new(name, "未就绪", "当前尚未完成公网入口登记。可在「允许连接本机」查看邀请状态。", ComponentState.Unknown, Required: false);
        return new(name, "已登记", "公网入口已登记。实际能否建立直连，还需从另一台设备验证。", ComponentState.Ready, Required: false);
    }

    private async Task<LocalCheck> CheckLocalControlAsync()
    {
        const string name = "本机管理与屏幕";
        var credential = ReadSunshineCredential();
        if (credential is null)
            return new(name, "需设置", "当前 Windows 账号没有保存的本机管理凭据。请在下方展开「本机管理」完成设置。", ComponentState.NeedsAttention);

        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(4));
        try
        {
            var engine = await _sunshineApi.GetDisplayPreparationAsync(credential.Username, credential.Secret, timeout.Token);
            var displays = engine.State.Displays.Count(display => display.Width > 0 && display.Height > 0);
            if (engine.ActiveStreams > 0)
                return new(name, "有会话", $"本机管理已验证。当前有 {engine.ActiveStreams} 路串流、{displays} 个活动屏幕。", ComponentState.Ready);
            if (displays == 0)
                return new(name, "无活动屏幕", "请点亮物理显示器，或在「屏幕与虚拟屏」中检查虚拟屏幕。", ComponentState.NeedsAttention);
            return new(name, "已验证", $"本机可读取引擎状态，检测到 {displays} 个活动屏幕。", ComponentState.Ready);
        }
        catch (HttpRequestException error) when (error.StatusCode is HttpStatusCode.Unauthorized or HttpStatusCode.Forbidden)
        {
            return new(name, "授权失败", "引擎拒绝了当前 Windows 账号的管理凭据。请在下方检查「本机管理」。", ComponentState.NeedsAttention);
        }
        catch (OperationCanceledException)
        {
            return new(name, "未响应", "本机管理接口未在 4 秒内响应。请查看引擎日志。", ComponentState.NeedsAttention);
        }
        catch (Exception error) when (error is HttpRequestException or IOException or JsonException or KeyNotFoundException
            or InvalidOperationException or FormatException or UnauthorizedAccessException)
        {
            return new(name, "需处理", "无法读取本机管理或屏幕状态。请检查引擎与整合安装包版本，并查看运行日志。", ComponentState.NeedsAttention);
        }
    }

    private static LocalCheck CheckDisplayRecovery()
    {
        const string name = "屏幕布局恢复";
        try
        {
            return DisplayRecoveryJournal.Read()?.Phase switch
            {
                "Fault" => new(name, "需修复", "上一次屏幕布局恢复没有完成。请在「屏幕与虚拟屏」中使用「恢复桌面布局」。", ComponentState.NeedsAttention),
                "Restoring" or "Aborted" => new(name, "恢复中", "Windows 正在恢复上一条会话的屏幕布局。完成后可重新检查。", ComponentState.NeedsAttention),
                "AwaitingApplication" => new(name, "等待应用退出", "上一条会话仍保留应用，退出后可完成屏幕布局恢复。", ComponentState.Unknown),
                "AwaitingMicrophone" => new(name, "等待设备恢复", "Windows 正在恢复上一条会话的录音设备。请稍后重新检查。", ComponentState.Unknown),
                "AwaitingEngine" => new(name, "等待引擎", "桌面已恢复，正在等待串流引擎确认配置。请检查上方的引擎状态。", ComponentState.Unknown),
                "Preparing" or "Ready" or "Switching" =>
                    new(name, "处理中", "已有连接正在准备或切换屏幕。正在使用的屏幕设置会在事务结束后释放。", ComponentState.Unknown),
                _ => new(name, "正常", "当前没有阻塞新连接的屏幕布局恢复。", ComponentState.Ready)
            };
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or JsonException)
        {
            return new(name, "读取失败", "无法读取当前恢复状态。请查看运行日志。", ComponentState.NeedsAttention);
        }
    }

    private void RenderLocalChecks(IReadOnlyList<LocalCheck> checks)
    {
        _localChecks = checks;
        var failure = checks.FirstOrDefault(check => check.Blocks);
        var pending = checks.FirstOrDefault(check => check.Required && check.State == ComponentState.Unknown);
        var status = failure ?? pending;
        LocalHostDiagnosisTitle.Text = failure is not null ? "本机连接需要处理" : pending is not null ? "本机正在准备连接" : "本机必要检查已通过";
        LocalHostDiagnosisTitle.Foreground = ResourceBrush(status is null ? "SuccessBrush" : "WarningBrush");
        LocalHostDiagnosisDetail.Text = status is null
            ? "本机服务检查已通过。远程连接仍需使用对端可达的局域网或公网路径。"
            : $"{status.Name}：{status.Detail}";
        LocalHostDiagnosisRows.ItemsSource = checks.Select(check =>
            new LocalCheckRow(check.Name, check.Status, check.Detail, StateBrush(check.State))).ToArray();
    }
}
