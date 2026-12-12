using System.ComponentModel;
using System.Diagnostics;

namespace PiuLink.Mac;

internal static class MacDirectoryTransfer
{
    private static string Helper => Path.Combine(DesktopPlatform.MacHelpers, "PiuLinkHost.app", "Contents", "MacOS",
        "PiuLinkDirectoryTransfer");

    internal static bool IsAvailable => OperatingSystem.IsMacOS() && File.Exists(Helper);

    internal static async Task PackAsync(string source, string archive, CancellationToken token)
    {
        token.ThrowIfCancellationRequested();
        if (!IsAvailable) throw new IOException("此安装版本缺少文件夹传输组件。");
        var start = new ProcessStartInfo(Helper)
        {
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true
        };
        start.ArgumentList.Add("pack");
        start.ArgumentList.Add(source);
        start.ArgumentList.Add(archive);
        Process process;
        try { process = Process.Start(start) ?? throw new IOException("无法启动文件夹传输组件。"); }
        catch (Win32Exception error) { throw new IOException("无法启动文件夹传输组件。", error); }
        using (process)
        {
            var stdout = process.StandardOutput.BaseStream.CopyToAsync(Stream.Null);
            var stderr = process.StandardError.BaseStream.CopyToAsync(Stream.Null);
            try { await process.WaitForExitAsync(token).ConfigureAwait(false); }
            catch (OperationCanceledException)
            {
                try { process.Kill(); }
                catch (InvalidOperationException) when (process.HasExited) { }
                await process.WaitForExitAsync().ConfigureAwait(false);
                throw;
            }
            finally { await Task.WhenAll(stdout, stderr).ConfigureAwait(false); }
            token.ThrowIfCancellationRequested();
            if (process.ExitCode != 0 || !File.Exists(archive))
                throw new IOException("无法准备文件夹。请检查文件夹内容、可用磁盘空间和 16 GiB 上限。");
        }
    }
}
