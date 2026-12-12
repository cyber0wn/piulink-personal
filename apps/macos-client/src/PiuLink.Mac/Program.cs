using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.ApplicationLifetimes;
using Avalonia.Dialogs;
using Avalonia.Markup.Xaml;

namespace PiuLink.Mac;

internal static class Program
{
    [STAThread]
    public static int Main(string[] args)
    {
        if (OperatingSystem.IsMacOS())
        {
            if (args.FirstOrDefault() == "--probe-host")
                return MacClientProbe.RunAsync(args, Console.Out).GetAwaiter().GetResult();
            if (args.FirstOrDefault() is "--check" or "--probe" or "--ports" or "--set-port")
                return MacConnectionCli.RunAsync(args, Console.Out, Console.Error).GetAwaiter().GetResult();
            MacDesktopStartup.WaitForDisplay();
        }
        var builder = AppBuilder.Configure<App>().UsePlatformDetect().LogToTrace();
        // Xvfb and some remote desktops share a D-Bus session with the physical display.
        // Keep the file chooser in the same display as the sending window.
        if (OperatingSystem.IsLinux()) builder.UseManagedSystemDialogs();
        return builder.StartWithClassicDesktopLifetime(args);
    }
}

public sealed partial class App : Application
{
    public override void Initialize()
    {
        AvaloniaXamlLoader.Load(this);
        Name = "PiuLink";
        RequestedThemeVariant = Avalonia.Styling.ThemeVariant.Light;
    }
    public override void OnFrameworkInitializationCompleted()
    {
        if (ApplicationLifetime is IClassicDesktopStyleApplicationLifetime desktop)
        {
            var connectTarget = OperatingSystem.IsMacOS() ? desktop.Args switch
            {
                ["--connect-host", var t] => t,
                ["--connect-host", var t, "--connect-password", _] => t,
                _ => null
            } : null;
            var connectPassword = OperatingSystem.IsMacOS() && desktop.Args is ["--connect-host", _, "--connect-password", var pwd] ? pwd : null;
            var window = new MainWindow {
                StartupHostProbe = OperatingSystem.IsMacOS() && desktop.Args is ["--check-host", var address] ? address : null,
                StartupConnectHost = connectTarget,
                StartupConnectPassword = connectPassword
            };
            desktop.MainWindow = window;
            if (OperatingSystem.IsMacOS())
            {
                desktop.ShutdownMode = ShutdownMode.OnMainWindowClose;
                if (TryGetFeature(typeof(IActivatableLifetime)) is IActivatableLifetime activation)
                {
                    void Reopen(object? sender, ActivatedEventArgs args)
                    {
                        if (args.Kind == ActivationKind.Reopen) window.RevealMacWindow();
                    }
                    activation.Activated += Reopen;
                    window.Closed += (_, _) => activation.Activated -= Reopen;
                }
            }
        }
        base.OnFrameworkInitializationCompleted();
    }
}
