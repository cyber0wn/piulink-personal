namespace PiuLink.Host.Linux;

internal sealed record LinuxDisplay(int CaptureIndex, string CaptureOutput, string DeviceId, string Name, bool IsPrimary, bool IsVirtual,
    int Width, int Height, int RefreshRate, LinuxDisplay.Rectangle Bounds)
{
    internal sealed record Rectangle(int X, int Y, int Width, int Height);

    internal static bool IsNiri => Environment.GetEnvironmentVariable("PIULINK_CAPTURE_BACKEND") == "niri";

    internal static Task<LinuxDisplay?> ReadAsync(CancellationToken token) =>
        IsNiri ? NiriDisplay.ReadAsync(token) : X11Display.ReadAsync(token);
}
