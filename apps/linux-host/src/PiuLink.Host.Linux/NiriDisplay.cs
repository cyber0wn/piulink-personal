using System.Net.Sockets;
using System.Text.Json;

namespace PiuLink.Host.Linux;

internal static class NiriDisplay
{
    private static readonly JsonSerializerOptions Json = new() { PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower };

    internal static async Task<LinuxDisplay?> ReadAsync(CancellationToken token)
    {
        var socketPath = Environment.GetEnvironmentVariable("NIRI_SOCKET");
        if (string.IsNullOrEmpty(socketPath)) return null;
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(token);
        timeout.CancelAfter(TimeSpan.FromSeconds(2));
        try
        {
            var configured = Environment.GetEnvironmentVariable("PIULINK_OUTPUT_NAME");
            if (string.IsNullOrEmpty(configured))
            {
                var focused = await QueryAsync(socketPath, "FocusedOutput", timeout.Token);
                if (ToDisplay(focused.Deserialize<Output>(Json), true) is { } display) return display;
            }

            var outputs = (await QueryAsync(socketPath, "Outputs", timeout.Token))
                .Deserialize<Dictionary<string, Output>>(Json);
            if (outputs is null) return null;
            if (!string.IsNullOrEmpty(configured))
                return outputs.TryGetValue(configured, out var output) ? ToDisplay(output, false) : null;

            return outputs.OrderBy(pair => pair.Key, StringComparer.Ordinal)
                .Select(pair => ToDisplay(pair.Value, false)).FirstOrDefault(display => display is not null);
        }
        catch (Exception error) when (error is SocketException or IOException or JsonException
            || (error is OperationCanceledException && !token.IsCancellationRequested))
        {
            return null;
        }
    }

    private static async Task<JsonElement> QueryAsync(string path, string request, CancellationToken token)
    {
        using var socket = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
        await socket.ConnectAsync(new UnixDomainSocketEndPoint(path), token);
        using var stream = new NetworkStream(socket);
        await stream.WriteAsync(System.Text.Encoding.UTF8.GetBytes(JsonSerializer.Serialize(request) + "\n"), token);
        using var reader = new StreamReader(stream);
        var reply = await reader.ReadLineAsync(token) ?? throw new IOException("Empty niri IPC response.");
        using var document = JsonDocument.Parse(reply);
        if (!document.RootElement.TryGetProperty("Ok", out var result) || !result.TryGetProperty(request, out var value))
            throw new IOException("Unexpected niri IPC response.");
        return value.Clone();
    }

    private static LinuxDisplay? ToDisplay(Output? output, bool focused)
    {
        if (output?.CurrentMode is not int index || output.Logical is not { } logical ||
            output.Modes is not { } modes || index < 0 || index >= modes.Length || string.IsNullOrEmpty(output.Name))
            return null;
        var mode = modes[index];
        var rotated = logical.Transform is "90" or "270" or "Flipped90" or "Flipped270";
        var (width, height) = rotated ? (mode.Height, mode.Width) : (mode.Width, mode.Height);
        // Companion presents a single fixed display, while Sunshine identifies it by connector name.
        return new(0, output.Name, "linux-niri-" + output.Name, output.Name, focused, false,
            width, height, (int)Math.Round(mode.RefreshRate / 1000.0),
            new(logical.X, logical.Y, logical.Width, logical.Height));
    }

    private sealed record Output(string Name, Mode[] Modes, int? CurrentMode, LogicalOutput? Logical);
    private sealed record Mode(int Width, int Height, int RefreshRate);
    private sealed record LogicalOutput(int X, int Y, int Width, int Height, string Transform);
}
