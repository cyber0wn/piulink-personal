using System.Diagnostics;
using System.IO;
using System.Reflection;
using PiuLink.Host.Core.Sunshine;
using System.Windows;
using System.Windows.Controls;
using PiuLink.Desktop;
using TextBlock = System.Windows.Controls.TextBlock;
using Button = System.Windows.Controls.Button;
using Panel = System.Windows.Controls.Panel;

namespace PiuLink.Host;

public partial class MainWindow : ILocalSettings
{
    private Window? _desktop;
    private InviteDialog? _inviteForm;
    private readonly Dictionary<string, FrameworkElement> _sections = new();
    private readonly ContentControl _inviteOptions = new();
    private readonly ContentControl _browserOptions = new();
    private readonly ContentControl _serviceLogs = new();
    private Window InteractionWindow => _desktop ?? this;

    internal bool OpenIntegrated(string section = "Home")
    {
        var clientDirectory = Path.GetFullPath(Path.Combine(AppContext.BaseDirectory, "..", "PiuLink Client"));
        if (section is "Home" or "Access")
        {
            var nativeClient = Path.Combine(clientDirectory, "PiuLink.Client.Rust.exe");
            if (File.Exists(nativeClient))
            {
                var launch = new ProcessStartInfo(nativeClient) { WorkingDirectory = clientDirectory };
                if (section == "Access") launch.ArgumentList.Add("--local-access");
                try
                {
                    using var process = Process.Start(launch);
                    if (process != null) return true;
                }
                catch (System.ComponentModel.Win32Exception) { }
            }
        }
        if (_desktop == null)
        {
            var clientPath = Path.Combine(clientDirectory, "PiuLink.Client.dll");
            if (!File.Exists(clientPath)) return false;
            var assembly = Assembly.LoadFrom(clientPath);
            var type = assembly.GetType("PiuLink.Client.MainWindow", true)!;
            if (!typeof(ISuiteNavigation).IsAssignableFrom(type)) return false;
            Assembly.LoadFrom(Path.Combine(clientDirectory, "PiuLink.Client.Core.dll"));
            _desktop = (Window)Activator.CreateInstance(type, new object[] { this })!;
            _desktop.Closed += (_, _) => {
                SetTabletStep(TabletStep.Off);
                _desktop = null;
                _inviteOptions.Content = null;
                _inviteForm?.Close();
                _inviteForm = null;
                _serviceLogs.Content = null;
                _webAccess?.Close();
                _browserOptions.Content = null;
            };
        }
        _desktop.Show();
        if (_desktop.WindowState == WindowState.Minimized) _desktop.WindowState = WindowState.Normal;
        ((ISuiteNavigation)_desktop).OpenSection(section);
        _desktop.Activate();
        return true;
    }

    public FrameworkElement GetSection(string section)
    {
        if (_sections.Count == 0) BuildSections();
        if (section == "TabletGuide") {
            if (!DeviceAccessRequested()) SetTabletStep(TabletStep.Copy);
            return _sections["Access"];
        }
        if (section == "Network") _ = LoadWakeOnLanStatusAsync();
        if (section == "Screen") {
            LoadVirtualDisplayStatus();
            if (_displayState == null) _ = LoadDisplaySettingsAsync();
        }
        return _sections[section];
    }

    public FrameworkElement? GetAccessOptions()
    {
        if (_sections.Count == 0) BuildSections();
        return _sections.GetValueOrDefault("AccessOptions");
    }

    private static FrameworkElement TakeBody(ContentControl source)
    {
        var body = (FrameworkElement)source.Content;
        source.Content = null;
        return body;
    }

    private static StackPanel Stack(params FrameworkElement[] controls)
    {
        var stack = new StackPanel();
        foreach (var control in controls) stack.Children.Add(control);
        return stack;
    }

    private FrameworkElement PairedDevicesSection()
    {
        var devices = new System.Windows.Controls.ListBox { MinWidth = 160, DisplayMemberPath = "Name" };
        devices.SetResourceReference(StyleProperty, "SegmentedPillListBoxStyle");
        var remove = new Button { Content = "移除配对", Margin = new Thickness(8, 0, 0, 0), IsEnabled = false };
        var refresh = new Button { Content = "刷新", Margin = new Thickness(8, 0, 0, 0) };

        var status = new TextBlock { Margin = new Thickness(0, 6, 0, 0) };
        var body = Stack(Row("设备", devices, status), Row("管理配对", Buttons(refresh, remove)));
        var section = Disclosure(HostSymbol.Device, body);
        section.Header = "已配对设备";
        async Task Load()
        {
            body.IsEnabled = false;
            try {
                if (ReadSunshineCredential() is not { } auth) { status.Text = "本机服务尚未就绪。"; return; }
                var paired = await _sunshineApi.GetPairedDevicesAsync(auth.Username, auth.Secret);
                var previous = (devices.SelectedItem as SunshineApiClient.PairedDevice)?.Id;
                devices.ItemsSource = paired;
                devices.SelectedItem = paired.FirstOrDefault(item => item.Id == previous);
                status.Text = $"已配对 {paired.Count} 台设备";
                section.Header = $"已配对设备 · {paired.Count}";
            }
            catch (Exception ex) { status.Text = ex.Message; }
            finally { body.IsEnabled = true; }
        }
        section.IsVisibleChanged +=  async (_, _) => { if (section.IsVisible) await Load(); };
        refresh.Click += async (_, _) => { if (section.IsVisible) await Load(); };
        devices.SelectionChanged += (_, _) => remove.IsEnabled = devices.SelectedItem != null;
        remove.Click += async (_, _) => {
            if (devices.SelectedItem is not SunshineApiClient.PairedDevice selected || ReadSunshineCredential() is not { } auth) return;
            if (PiuLink.Desktop.DesktopDialog.Show(InteractionWindow, $"移除“{selected.Name}”后，需要重新配对才能连接。",
                "移除配对", MessageBoxButton.OKCancel, MessageBoxImage.Warning, MessageBoxResult.Cancel,
                primaryLabel: "移除配对") != MessageBoxResult.OK) return;
            body.IsEnabled = false;
            try { await _sunshineApi.RevokePairingAsync(selected.Id, auth.Username, auth.Secret); await Load(); }
            catch (Exception ex) { status.Text = ex.Message; }
            finally { body.IsEnabled = true; }
        };
        return section;
    }

    private void Reveal(FrameworkElement element)
    {
        for (DependencyObject? parent = element; parent != null; parent = LogicalTreeHelper.GetParent(parent))
            if (parent is Expander expander) expander.IsExpanded = true;
        element.Dispatcher.BeginInvoke(new Action(element.BringIntoView));
    }

    private void ShowInlineInvite(InviteDialog dialog, Action<bool>? completed = null)
    {
        _inviteForm?.Close();
        _inviteForm = dialog;
        _inviteOptions.Content = dialog.Embed(accepted => {
            _inviteOptions.Content = null;
            _inviteForm = null;
            dialog.Close();
            completed?.Invoke(accepted);
        });
        Reveal(_inviteOptions);
    }
}
