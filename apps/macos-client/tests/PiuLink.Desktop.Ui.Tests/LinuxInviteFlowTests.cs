using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.VisualTree;
using PiuLink.Client.Core.Storage;
using PiuLink.Mac;

internal static class LinuxInviteFlowTests
{
    internal static async Task CheckAsync(string directory, CancellationToken token)
    {
        if (!OperatingSystem.IsLinux()) throw new PlatformNotSupportedException();
        var hostTool = Path.Combine(directory, "fixture-cli");
        var enabled = Path.Combine(directory, "enabled");
        var policy = Path.Combine(directory, "allowed");
        var calls = Path.Combine(directory, "calls");
        File.WriteAllText(hostTool, """
            #!/bin/sh
            set -eu
            cd "$(dirname "$0")"
            echo "$1" >> calls
            case "$1" in
              doctor) printf '{"engineReady":true,"allowPublicDirect":%s,"inviteEnabled":%s}\n' "$(cat allowed)" "$(cat enabled)" ;;
              invite-service) echo "https://example.invalid/" ;;
              invite-off) echo false > enabled ;;
              invite) echo true > enabled; echo "https://example.invalid/#fixture-invite" ;;
              *) exit 2 ;;
            esac
            """ + "\n");
        File.SetUnixFileMode(hostTool, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
        File.WriteAllText(policy, "true");
        File.WriteAllText(enabled, "true");
        var previous = Environment.GetEnvironmentVariable("PIULINK_HOST_CLI");
        Environment.SetEnvironmentVariable("PIULINK_HOST_CLI", hostTool);
        var repository = new JsonHostRepository(Path.Combine(directory, "hosts.json"));
        MainWindow? window = null;
        async Task<ToggleSwitch> OpenAsync()
        {
            File.WriteAllText(calls, "");
            window = new MainWindow(repository);
            window.Show();
            var toggle = window.GetVisualDescendants().OfType<ToggleSwitch>()
                .Single(control => AutomationProperties.GetName(control) == "开启邀请");
            await WaitAsync(() => File.ReadAllLines(calls).Contains("invite-service"), token);
            await Task.Delay(250, token);
            if (File.ReadAllLines(calls).Contains("invite")) throw new Exception("Opening the GUI published an invitation.");
            return toggle;
        }
        try
        {
            var toggle = await OpenAsync();
            if (toggle.IsChecked != true || !toggle.IsEnabled) throw new Exception("The persisted invitation was not restored.");
            toggle.IsChecked = false;
            await WaitAsync(() => File.ReadAllText(enabled).Trim() == "false" && toggle.IsEnabled, token);
            window!.Close();
            toggle = await OpenAsync();
            if (toggle.IsChecked != false || !toggle.IsEnabled) throw new Exception("A revoked invitation reopened.");
            toggle.IsChecked = true;
            await WaitAsync(() => File.ReadAllLines(calls).Contains("invite") && toggle.IsEnabled && toggle.IsChecked == true, token);
            if (File.ReadAllLines(calls).Count(call => call == "invite") != 1) throw new Exception("One click must register once.");
            window!.Close();
            File.WriteAllText(policy, "false");
            File.WriteAllText(enabled, "false");
            toggle = await OpenAsync();
            if (toggle.IsChecked != false || toggle.IsEnabled) throw new Exception("The disabled public-direct policy was ignored.");
            Console.WriteLine("Persisted open, explicit close, closed after restart, explicit open, public-direct off: passed.");
        }
        finally
        {
            window?.Close();
            Environment.SetEnvironmentVariable("PIULINK_HOST_CLI", previous);
        }
    }

    private static async Task WaitAsync(Func<bool> condition, CancellationToken token)
    {
        while (!condition()) await Task.Delay(25, token);
    }
}
