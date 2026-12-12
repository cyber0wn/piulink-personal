namespace PiuLink.Host.Services;

internal static partial class DisplayTopologyService
{
    internal static IReadOnlyDictionary<string, string> WindowMonitorTargetPaths() =>
        UniqueWindowMonitorTargetPaths(ReadActive().Paths.Select(path =>
            (GetSourceName(path), GetTargetName(path).DevicePath)));

    internal static IReadOnlyDictionary<string, string> UniqueWindowMonitorTargetPaths(
        IEnumerable<(string Source, string TargetPath)> routes)
    {
        var result = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        foreach (var source in routes.Where(route => !string.IsNullOrWhiteSpace(route.Source))
            .GroupBy(route => route.Source, StringComparer.OrdinalIgnoreCase))
        {
            // A cloned source provides no way to tell which physical monitor contains a window.
            var paths = source.Select(route => route.TargetPath).Distinct(StringComparer.OrdinalIgnoreCase).ToArray();
            if (paths is [var path] && !string.IsNullOrWhiteSpace(path))
                result.Add(source.Key, path);
        }
        return result;
    }
}
