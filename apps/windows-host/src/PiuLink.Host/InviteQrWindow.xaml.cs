using System.Security.Cryptography;
using System.Windows;
using PiuLink.Desktop;
using PiuLink.Host.Services;
using PiuLink.Rendezvous;

namespace PiuLink.Host;

internal partial class InviteQrWindow : Window
{
    private readonly string _deviceId;
    private readonly Action? _onPasswordChanged;
    internal string? InvitationTag { get; }

    /// <summary>
    /// 初始化 RustDesk 风格的 9 位设备 ID 与双模式密码管理窗口
    /// </summary>
    /// <param name="invitation">当前已发布的 Host 邀请信息</param>
    /// <param name="deviceId">本机 9 位设备 ID（可空，默认展示占位符）</param>
    /// <param name="onPasswordChanged">固定密码或临时密码变更时的同步回调</param>
    internal InviteQrWindow(HostInvite invitation, string? deviceId = null, Action? onPasswordChanged = null)
    {
        InitializeComponent();
        FluidWindowMotion.Attach(this, RootCard);
        MaxHeight = SystemParameters.WorkArea.Height;
        InvitationTag = CreateInvitationTag(invitation);
        _onPasswordChanged = onPasswordChanged;
        _deviceId = string.IsNullOrWhiteSpace(deviceId) ? "" : DeviceIdProtocol.NormalizeDeviceId(deviceId);

        // 1. 渲染 9 位设备 ID、当前临时密码与已保存的固定密码
        DeviceIdText.Text = string.IsNullOrEmpty(_deviceId)
            ? "等待服务注册…"
            : DeviceIdProtocol.FormatDeviceId(_deviceId);
        TempPasswordText.Text = InvitePreferences.TempPassword;
        FixedPasswordBox.Text = InvitePreferences.FixedPassword;
        ServerUrlBox.Text = InvitePreferences.Service;
    }

    internal static string? CreateInvitationTag(HostInvite invitation)
    {
        if (invitation.AccessSecret is not { } secret) return null;
        var bytes = Convert.FromHexString(secret);
        try { return Convert.ToHexString(SHA256.HashData(bytes)); }
        finally { CryptographicOperations.ZeroMemory(bytes); }
    }

    private void ShowFeedback(string text)
    {
        PasswordFeedbackText.Text = text;
        PasswordFeedbackText.Visibility = Visibility.Visible;
    }

    private void CopyDeviceId_Click(object sender, RoutedEventArgs e)
    {
        if (string.IsNullOrEmpty(_deviceId)) return;
        System.Windows.Clipboard.SetText(_deviceId);
        ShowFeedback("✓ 已复制 9 位设备 ID");
    }

    private void CopyTempPassword_Click(object sender, RoutedEventArgs e)
    {
        System.Windows.Clipboard.SetText(InvitePreferences.TempPassword);
        ShowFeedback("✓ 已复制临时密码");
    }

    private void RefreshTempPassword_Click(object sender, RoutedEventArgs e)
    {
        // 1. 刷新临时密码并触发重新同步密码摘要到服务端
        TempPasswordText.Text = InvitePreferences.RefreshTempPassword();
        _onPasswordChanged?.Invoke();
        ShowFeedback("✓ 临时密码已刷新并同步");
    }

    private void SaveFixedPassword_Click(object sender, RoutedEventArgs e)
    {
        // 1. 保存 DPAPI 加密固定密码并通知服务端更新摘要
        InvitePreferences.FixedPassword = FixedPasswordBox.Text;
        _onPasswordChanged?.Invoke();
        ShowFeedback(string.IsNullOrWhiteSpace(InvitePreferences.FixedPassword)
            ? "✓ 已清空固定密码（当前仅启用临时密码）"
            : "✓ 固定密码已保存，支持无人值守免弹窗连接");
    }

    private void SaveServerUrl_Click(object sender, RoutedEventArgs e)
    {
        try
        {
            // 1. 校验并保存自建服务器地址（支持 http://IP:端口/piulink/）
            InvitePreferences.Service = ServerUrlBox.Text;
            ServerUrlBox.Text = InvitePreferences.Service;
            _onPasswordChanged?.Invoke();
            ShowFeedback("✓ 服务器地址已保存，重开邀请或重启被控端后立即生效");
        }
        catch (Exception ex)
        {
            ShowFeedback("✕ " + ex.Message);
        }
    }
}
