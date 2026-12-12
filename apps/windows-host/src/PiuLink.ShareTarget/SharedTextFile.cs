using System.IO;

namespace PiuLink.Sharing;

internal static class SharedTextFile
{
    internal static string LocalData => Environment.GetEnvironmentVariable("PIULINK_PROFILE_LOCALAPPDATA") is { Length: > 0 } value
        ? value : Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
    private static string Folder => Path.Combine(LocalData, "PiuLink", "shared-text");
    internal static string PathFor(Guid id) => Path.Combine(Folder, $"PiuLink-text-{id:N}.txt");

    internal static async Task<Guid> CreateAsync(string text)
    {
        Directory.CreateDirectory(Folder);
        var id = Guid.NewGuid();
        try { await File.WriteAllTextAsync(PathFor(id), text); }
        catch { Delete(id); throw; }
        return id;
    }

    internal static void Delete(Guid id) => TryDelete(PathFor(id));

    private static void TryDelete(string path)
    {
        try { File.Delete(path); }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
    }

    internal static void PruneExpired()
    {
        try
        {
            if (!Directory.Exists(Folder) || (File.GetAttributes(Folder) & FileAttributes.ReparsePoint) != 0) return;
            var cutoff = DateTime.UtcNow.AddDays(-7);
            foreach (var path in Directory.EnumerateFiles(Folder, "PiuLink-text-*.txt"))
            {
                var stem = Path.GetFileNameWithoutExtension(path)["PiuLink-text-".Length..];
                // Versions before queue ownership was recorded included a timestamp in the name.
                var legacy = stem.Length == 48 && stem[8] == '-' && stem[15] == '-' &&
                    stem[..8].All(char.IsAsciiDigit) && stem[9..15].All(char.IsAsciiDigit);
                if (!Guid.TryParseExact(legacy ? stem[16..] : stem, "N", out _) ||
                    (File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0) continue;
                if (File.GetLastWriteTimeUtc(path) < cutoff) TryDelete(path);
            }
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
    }
}
