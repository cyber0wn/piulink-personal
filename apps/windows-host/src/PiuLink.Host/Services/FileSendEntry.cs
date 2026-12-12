using PiuLink.Sharing;
using System.IO;
using System.Text.Json;
using Microsoft.Win32;

namespace PiuLink.Host.Services;

internal static class FileSendEntry
{
    private static string QueuePath => Path.Combine(SharedTextFile.LocalData, "PiuLink", "send-queue");
    public static void RemoveLegacyRegistration()
    {
        const string verb = @"Software\Classes\*\shell\PiuLink.Send";
        const string arguments = " --send \"%1\"";
        try
        {
            using var installed = Registry.LocalMachine.OpenSubKey(verb + @"\command");
            if (!string.Equals(installed?.GetValue(null) as string, $"\"{Environment.ProcessPath}\"{arguments}",
                    StringComparison.OrdinalIgnoreCase))
                return;

            using var legacy = Registry.CurrentUser.OpenSubKey(verb + @"\command");
            if (legacy?.GetValue(null) is string command &&
                command.EndsWith("\\PiuLink.Host.exe\"" + arguments, StringComparison.OrdinalIgnoreCase))
                Registry.CurrentUser.DeleteSubKeyTree(verb, throwOnMissingSubKey: false);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or System.Security.SecurityException)
        {
            // The installed verb is still present if the user registry is read-only.
        }
    }
    public static string Enqueue(string[] paths, Guid? stagedText = null)
    {
        Directory.CreateDirectory(QueuePath);
        var target = Path.Combine(QueuePath, Guid.NewGuid().ToString("N") + ".json");
        var temporary = target + ".tmp";
        try
        {
            File.WriteAllText(temporary, stagedText is Guid id ? JsonSerializer.Serialize(id) : JsonSerializer.Serialize(paths));
            File.Move(temporary, target);
            return target;
        }
        finally { if (File.Exists(temporary)) File.Delete(temporary); }
    }
    public static void Cancel(string? ticket, Guid? staged)
    {
        if (ticket is null) return;
        try
        {
            // A primary instance may already have claimed the ticket.
            var canceled = ticket + ".canceled";
            File.Move(ticket, canceled);
            if (staged is Guid id) SharedTextFile.Delete(id);
            File.Delete(canceled);
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
    }

    internal sealed class Batch : IDisposable
    {
        public List<string> Paths { get; } = [];
        private readonly List<(Guid Id, FileStream Lease)> _owned = [];

        internal void AddSharedText(Guid id)
        {
            var path = SharedTextFile.PathFor(id);
            var lease = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read);
            _owned.Add((id, lease));
            Paths.Add(path);
        }

        public void Dispose()
        {
            foreach (var (id, lease) in _owned) { lease.Dispose(); SharedTextFile.Delete(id); }
            _owned.Clear();
        }
    }

    public static Batch Drain()
    {
        var batch = new Batch();
        if (!Directory.Exists(QueuePath)) return batch;
        foreach (var file in Directory.GetFiles(QueuePath, "*.json"))
        {
            var claimed = file + ".claim";
            try { File.Move(file, claimed); }
            catch (IOException) { continue; }
            try
            {
                using var entry = JsonDocument.Parse(File.ReadAllText(claimed));
                if (entry.RootElement.ValueKind == JsonValueKind.Array)
                    batch.Paths.AddRange((entry.RootElement.Deserialize<string[]>() ?? []).Where(File.Exists));
                else if (entry.RootElement.ValueKind == JsonValueKind.String && entry.RootElement.TryGetGuid(out var id))
                {
                    if (File.Exists(SharedTextFile.PathFor(id))) batch.AddSharedText(id);
                }
            }
            catch (IOException) { }
            catch (JsonException) { }
            finally
            {
                try { File.Delete(claimed); }
                catch (IOException) { }
                catch (UnauthorizedAccessException) { }
            }
        }
        return batch;
    }
}
