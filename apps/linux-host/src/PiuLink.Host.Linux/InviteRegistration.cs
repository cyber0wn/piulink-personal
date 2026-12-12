using PiuLink.Rendezvous;

namespace PiuLink.Host.Linux;

internal sealed class InviteRegistration(string directory, HostState state)
{
    private string SecretPath => Path.Combine(directory, "invite.key");
    private string ServicePath => Path.Combine(directory, "invite-service");

    internal bool IsEnabled => state.AllowPublicDirect && File.Exists(SecretPath);

    internal void SetPublicDirect(bool enabled)
    {
        using var gate = LockSettings();
        state.SaveAllowPublicDirect(enabled);
        if (!enabled) File.Delete(SecretPath);
    }

    internal string GetService()
    {
        try { return HostInvite.NormalizeService(File.ReadAllText(ServicePath).Trim()); }
        catch (FileNotFoundException) { return HostInvite.Base; }
        catch (DirectoryNotFoundException) { return HostInvite.Base; }
    }

    internal string SetService(string service)
    {
        var normalized = service == "official" ? HostInvite.Base : HostInvite.NormalizeService(service);
        using var gate = LockSettings();
        if (File.Exists(SecretPath))
            throw new InvalidOperationException("Stop the active invitation before changing its service.");
        WriteSettingsFile(ServicePath, normalized);
        return normalized;
    }

    internal bool ConfirmSharing()
    {
        var preference = Path.Combine(directory, "invite-warning-dismissed");
        if (File.Exists(preference)) return true;
        Console.Error.WriteLine("反诈骗提醒：邀请链接用于连接这台电脑。只发给认识的人，勿发到群聊或按陌生客服要求共享。");
        // Preserve the invite command's stdout contract for scripts.
        if (Console.IsInputRedirected || Console.IsOutputRedirected) return true;
        Console.Error.Write("生成链接？[y] 本次继续 / [a] 继续且下次不再提示 / [Enter] 取消：");
        var answer = Console.ReadLine()?.Trim();
        if (string.Equals(answer, "a", StringComparison.OrdinalIgnoreCase))
        {
            Directory.CreateDirectory(directory);
            File.WriteAllText(preference, "1");
            return true;
        }
        return string.Equals(answer, "y", StringComparison.OrdinalIgnoreCase);
    }

    internal async Task<string> EnableAsync(CancellationToken token)
    {
        string owner;
        string service;
        bool existed;
        using (LockSettings())
        {
            if (!state.AllowPublicDirect)
                throw new InvalidOperationException("Public direct connections are disabled. Enable public-direct before creating an invitation.");
            service = GetService();
            existed = File.Exists(SecretPath);
            owner = existed ? File.ReadAllText(SecretPath) : InvitePublisher.NewOwner();
        }
        var published = await InvitePublisher.PublishAsync(owner, token, service, state.ActiveHttpPort);
        if (!existed)
        {
            using (LockSettings())
            {
                if (state.AllowPublicDirect && !File.Exists(SecretPath))
                    WriteSettingsFile(SecretPath, owner);
            }
        }
        return published.Link;
    }

    public void Disable()
    {
        if (!Directory.Exists(directory)) return;
        using var gate = LockSettings();
        File.Delete(SecretPath);
    }

    private FileStream LockSettings()
    {
        Directory.CreateDirectory(directory);
        return new FileStream(Path.Combine(directory, "invite.lock"), new FileStreamOptions {
            Mode = FileMode.OpenOrCreate, Access = FileAccess.ReadWrite, Share = FileShare.None,
            UnixCreateMode = UnixFileMode.UserRead | UnixFileMode.UserWrite
        });
    }

    private static void WriteSettingsFile(string path, string text)
    {
        var temp = path + "." + Guid.NewGuid().ToString("N");
        try
        {
            using (var file = new FileStream(temp, new FileStreamOptions {
                Mode = FileMode.CreateNew, Access = FileAccess.Write,
                UnixCreateMode = UnixFileMode.UserRead | UnixFileMode.UserWrite
            }))
            using (var writer = new StreamWriter(file))
                writer.Write(text);
            File.Move(temp, path, overwrite: true);
        }
        finally { File.Delete(temp); }
    }

    internal async Task MaintainAsync(CancellationToken token)
    {
        while (!token.IsCancellationRequested)
        {
            if (IsEnabled)
            {
                try
                {
                    string owner;
                    string service;
                    using (LockSettings())
                    {
                        if (!IsEnabled) continue;
                        owner = File.ReadAllText(SecretPath);
                        service = GetService();
                    }
                    await InvitePublisher.PublishAsync(owner, token, service, state.ActiveHttpPort);
                }
                catch (Exception error) when (!token.IsCancellationRequested)
                { Console.Error.WriteLine($"Invite registration failed ({error.GetType().Name}). Retrying in 30 seconds."); }
            }
            await Task.Delay(TimeSpan.FromSeconds(30), token);
        }
    }
}
