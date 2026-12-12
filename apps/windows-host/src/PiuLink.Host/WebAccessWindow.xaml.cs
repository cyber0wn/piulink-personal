using System.Diagnostics;
using System.IO;
using System.Text.Json;
using System.Windows;
using System.Windows.Input;
using PiuLink.Desktop;
using PiuLink.Host.Services;

namespace PiuLink.Host;

public partial class WebAccessWindow : Window
{
    private Process? _process;
    private string? _link, _request;
    private CancellationTokenSource? _lifetime;
    private readonly SemaphoreSlim _commands = new(1);
    private WebPresentationAudio? _audio;
    private bool _presentation;
    private string? _controlRequest;
    internal WebAccessWindow()
    {
        InitializeComponent();
        FluidWindowMotion.Attach(this, RootCard);
        MaxHeight = Math.Max(240, SystemParameters.WorkArea.Height - 36);
        UpdateModeDetail();
        PresentationMode.Checked += (_, _) => UpdateModeDetail();
        PresentationMode.Unchecked += (_, _) => UpdateModeDetail();
        Closed += (_, _) => Stop();
    }

    private async void StartWeb(object sender, RoutedEventArgs e)
    {
        if (_process != null) return;
        _presentation = PresentationMode.IsChecked == true;
        using var lifetime = new CancellationTokenSource();
        using var process = new Process { StartInfo = new ProcessStartInfo(Path.Combine(AppContext.BaseDirectory,"piulink-web-host.exe")) {
            RedirectStandardInput=true, RedirectStandardOutput=true, UseShellExecute=false, CreateNoWindow=true,
            StandardInputEncoding=new System.Text.UTF8Encoding(false), StandardOutputEncoding=System.Text.Encoding.UTF8 } };
        var message = "网页访问组件在生成链接前已退出，请重试。";
        try {
            var service = InvitePreferences.Service;
            process.Start();
            _process=process; _lifetime=lifetime;
            PresentationMode.IsEnabled = false;
            StartButton.Visibility=Visibility.Collapsed; StopButton.Visibility=Visibility.Visible;
            StateText.Text="正在登记网页访问…"; Detail.Text=new Uri(service).Authority;
            if (!await SendCommand(new {service, presentation = _presentation}))
            {
                lifetime.Token.ThrowIfCancellationRequested();
                throw new IOException("无法向网页访问组件发送启动命令，请重试。");
            }
            while (await process.StandardOutput.ReadLineAsync(lifetime.Token) is { } line) {
                using var doc=JsonDocument.Parse(line);
                var value=doc.RootElement.GetProperty("value").GetString() ?? "";
                switch (doc.RootElement.GetProperty("type").GetString()) {
                    case "ready":
                        message = "本次网页访问已结束。";
                        WebIcon.Symbol=HostSymbol.Invitation;
                        _link=value; CopyButton.Visibility=Visibility.Visible; StateText.Text="等待浏览器连接";
                        Detail.Text="将网页链接发给信任的人。对方请求连接后，这里会显示确认码。"; break;
                    case "approval":
                        WebIcon.Symbol=HostSymbol.Shield;
                        if (value.Length!=64) throw new IOException("浏览器请求无效。");
                        _request=value; Code.Text=value[..6].ToUpperInvariant(); Code.Visibility=Visibility.Visible;
                        CopyButton.Visibility=Visibility.Collapsed; AllowButton.Visibility=DenyButton.Visibility=Visibility.Visible;
                        AllowButton.Content = _presentation ? "允许观看" : "允许控制";
                        StateText.Text = _presentation ? "对方请求观看演示" : "浏览器请求控制桌面";
                        Detail.Text = _presentation ? "请与对方核对确认码。允许后，对方可观看主显示器，控制权需单独申请。" :
                            "请与对方核对下方确认码。允许后，对方可以操作此电脑。";
                        Fallback.Clear();Fallback.Visibility=Visibility.Collapsed;Window.GetWindow(Code)?.Activate();DenyButton.Focus();break;
                    case "connected":
                        WebIcon.Symbol=HostSymbol.PrivateNetwork;
                        _link=null;
                        StateText.Text = _presentation ? "远程演示 · 仅观看" : "浏览器已连接 · P2P 直连";
                        Detail.Text = _presentation ? "对方正在观看主显示器。可在此聊天或加入通话。" : "对方可以查看主显示器并操作键鼠。关闭网页访问可立即结束控制。";
                        PresentationPanel.Visibility = _presentation ? Visibility.Visible : Visibility.Collapsed;
                        break;
                    case "chat": AddChat("访客", value); break;
                    case "voice": _audio?.Play(value); break;
                    case "control-request":
                        _controlRequest = value;
                        AllowButton.Content = "授予控制权";
                        AllowButton.Visibility = DenyButton.Visibility = Visibility.Visible;
                        StateText.Text = "对方申请控制";
                        Detail.Text = "授予后，对方可操作当前桌面。可随时收回控制权。";
                        break;
                    case "control":
                        _controlRequest = null;
                        AllowButton.Visibility = DenyButton.Visibility = Visibility.Collapsed;
                        RevokeButton.Visibility = value == "granted" ? Visibility.Visible : Visibility.Collapsed;
                        StateText.Text = value == "granted" ? "远程演示 · 对方正在控制" : "远程演示 · 仅观看";
                        Detail.Text = value == "granted" ? "可在下方收回控制权。" : "对方可观看主显示器。";
                        break;
                    case "error": message=value;break;
                }
            }
        } catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { message = "本次网页访问已结束。"; }
        catch (Exception ex) { if (!lifetime.IsCancellationRequested) message=ex.Message; }
        finally {
            Stop();
            if (_process!=null) {
                try { await process.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(4)); }
                catch (TimeoutException) { if (!process.HasExited) process.Kill(); }
            }
            _process=null; _lifetime=null; _link=null; _request=null;
            _controlRequest = null;
            PresentationPanel.Visibility = RevokeButton.Visibility = Visibility.Collapsed;
            PresentationMode.IsEnabled = true;
            Messages.Items.Clear();
            ChatText.Clear();
            VoiceStatus.Text = "";
            AllowButton.Visibility=DenyButton.Visibility=Code.Visibility=CopyButton.Visibility=StopButton.Visibility=Fallback.Visibility=Visibility.Collapsed;
            Fallback.Clear(); StartButton.Visibility=Visibility.Visible; StopButton.IsEnabled=true;
            WebIcon.Symbol=HostSymbol.Browser;
            StateText.Text="网页访问已关闭";Detail.Text=message;
        }
    }
    private async void Decide(object sender, RoutedEventArgs e)
    {
        if (_process == null) return;
        if (_controlRequest is { } controlRequest)
        {
            AllowButton.IsEnabled = DenyButton.IsEnabled = false;
            try { await SendCommand(new { type = "control", id = controlRequest, allow = sender == AllowButton }); }
            finally { AllowButton.IsEnabled = DenyButton.IsEnabled = true; }
            return;
        }
        if (_request == null) return;
        var id=_request;_request=null; AllowButton.Visibility=DenyButton.Visibility=Code.Visibility=Visibility.Collapsed;
        bool allow=sender==AllowButton;
        StateText.Text=allow?"正在建立直连…":"已拒绝请求"; Detail.Text="";
        await SendCommand(new {id,allow});
    }
    private async void CopyWeb(object sender, RoutedEventArgs e)
    {
        var link=_link;
        if (link==null || _lifetime==null) return;
        var result=await DesktopClipboard.CopyAsync(Window.GetWindow(CopyButton) ?? this,link,_lifetime.Token);
        if (_link!=link || !CopyButton.IsVisible || result==CopyResult.Canceled) return;
        if (result==CopyResult.Copied) {Detail.Text="网页链接已复制。请只分享给信任的人。";Fallback.Clear();Fallback.Visibility=Visibility.Collapsed;}
        else {Fallback.Text=link;Fallback.Visibility=Visibility.Visible;Fallback.Focus();Fallback.SelectAll();Detail.Text="剪贴板正被占用，可稍后按 Ctrl+C 复制。";}
    }
    private void StopWeb(object sender,RoutedEventArgs e) {StopButton.IsEnabled=false;Stop();}
    private void Stop() {
        _link=null;_request=null;_lifetime?.Cancel();
        LeaveVoice();
        try { _process?.StandardInput.Close(); }
        catch (Exception error) when (error is IOException or InvalidOperationException) { }
    }

    private void UpdateModeDetail()
    {
        bool presentation = PresentationMode.IsChecked == true;
        StartButton.Content = presentation ? "开启远程演示" : "开启网页访问";
        Detail.Text = presentation
            ? "对方可在浏览器观看主显示器、通话和聊天。演示开始后，可按需授予控制权。"
            : "链接可在 10 分钟内使用一次。你允许后，对方可在浏览器查看主显示器并操作键鼠。";
    }

    private async Task<bool> SendCommand(object command, bool audio = false)
    {
        var process = _process;
        var token = _lifetime?.Token ?? new CancellationToken(true);
        try
        {
            if (process == null || !await _commands.WaitAsync(audio ? 0 : Timeout.Infinite, token)) return false;
            try
            {
                await process.StandardInput.WriteLineAsync(JsonSerializer.Serialize(command).AsMemory(), token);
                return true;
            }
            finally { _commands.Release(); }
        }
        catch (Exception error) when (error is IOException or InvalidOperationException or OperationCanceledException)
        {
            return false;
        }
    }

    private async void RevokeControl(object sender, RoutedEventArgs e) => await SendCommand(new { type = "control", allow = false });

    private void AddChat(string author, string text)
    {
        if (Messages.Items.Count >= 100) Messages.Items.RemoveAt(0);
        string message = author + " · " + text;
        Messages.Items.Add(message);
        Messages.ScrollIntoView(message);
    }

    private async void SendChat(object sender, RoutedEventArgs e) => await SendChatAsync();

    private async void ChatKeyDown(object sender, System.Windows.Input.KeyEventArgs e)
    {
        if (e.Key != Key.Enter) return;
        e.Handled = true;
        await SendChatAsync();
    }

    private async Task SendChatAsync()
    {
        string text = ChatText.Text.Trim();
        if (text.Length == 0) return;
        ChatText.Clear();
        if (await SendCommand(new { type = "chat", text })) AddChat("我", text);
        else if (ChatText.Text.Length == 0) ChatText.Text = text;
    }

    private void ToggleVoice(object sender, RoutedEventArgs e)
    {
        if (_audio != null) { LeaveVoice(); return; }
        try
        {
            _audio = new WebPresentationAudio(frame => _ = SendCommand(new { type = "voice", text = frame }, audio: true),
                stopped => Dispatcher.InvokeAsync(() =>
                {
                    if (_audio != stopped) return;
                    LeaveVoice();
                    VoiceStatus.Text = "通话音频已中断，检查音频设备后可重新加入。";
                }));
            VoiceButton.Content = "退出通话";
            VoiceStatus.Text = "通话已开启。建议使用耳机。";
        }
        catch (Exception)
        {
            VoiceStatus.Text = "无法启用音频设备。请检查麦克风和播放设备。";
        }
    }

    private void LeaveVoice()
    {
        _audio?.Dispose();
        _audio = null;
        VoiceButton.Content = "加入通话";
        VoiceStatus.Text = "";
    }
}
