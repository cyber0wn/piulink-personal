using System.Net;
using System.Net.Sockets;
using System.Text;
using PiuLink.Mac;

internal static class MacHostLocalProbeTests
{
    internal static async Task CheckAsync(CancellationToken token)
    {
        var identity = Guid.NewGuid();
        int refusedPort;
        using (var reserved = new Socket(AddressFamily.InterNetwork, SocketType.Stream, ProtocolType.Tcp))
        {
            reserved.Bind(new IPEndPoint(IPAddress.Loopback, 0));
            refusedPort = ((IPEndPoint)reserved.LocalEndPoint!).Port;
        }
        var refused = await MacHostLocalProbe.CheckAsync(refusedPort, identity, token);
        Require(MacHostLocalConnection.Refused, refused, "closed port without a listener");

        string ServerInfo(Guid id, string format = "D") =>
            $"<root status_code=\"200\"><uniqueid>{id.ToString(format)}</uniqueid><currentgame>0</currentgame></root>";
        await CheckResponseAsync("unexpected protocol", "<html>Unrelated service</html>", identity,
            MacHostLocalConnection.InvalidResponse, token);
        await CheckResponseAsync("wrong Host", ServerInfo(Guid.NewGuid()), identity, MacHostLocalConnection.WrongIdentity, token);
        await CheckResponseAsync("unverified Host", ServerInfo(identity), null, MacHostLocalConnection.StatusUnavailable, token);
        await CheckResponseAsync("valid Host", ServerInfo(identity), identity, MacHostLocalConnection.Ready, token);
        await CheckResponseAsync("compact wire identity", ServerInfo(identity, "N"), identity,
            MacHostLocalConnection.Ready, token);
        await CheckResponseAsync("stalled response", ServerInfo(identity), identity, MacHostLocalConnection.TimedOut, token,
            stall: true);
        Console.WriteLine("PASS local Host diagnostics distinguish endpoint, identity and readiness");
    }

    private static async Task CheckResponseAsync(string name, string body, Guid? identity,
        MacHostLocalConnection expected, CancellationToken token, bool stall = false)
    {
        using var stop = CancellationTokenSource.CreateLinkedTokenSource(token);
        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var reply = ReplyAsync(listener, body, stall, stop.Token);
        try
        {
            int port = ((IPEndPoint)listener.LocalEndpoint).Port;
            var result = await MacHostLocalProbe.CheckAsync(port, identity, token,
                stall ? TimeSpan.FromMilliseconds(250) : null);
            Require(expected, result, name);
        }
        finally
        {
            stop.Cancel();
            try { await reply; }
            catch (OperationCanceledException) when (stop.IsCancellationRequested) { }
        }
    }

    private static async Task ReplyAsync(TcpListener listener, string body, bool stall, CancellationToken token)
    {
        using var client = await listener.AcceptTcpClientAsync(token);
        using var stream = client.GetStream();
        using var reader = new StreamReader(stream);
        if (await reader.ReadLineAsync(token) is not "GET /serverinfo HTTP/1.1")
            throw new InvalidDataException("Unexpected local diagnostics request.");
        while (await reader.ReadLineAsync(token) is { Length: > 0 }) { }
        var bytes = Encoding.UTF8.GetBytes(body);
        await stream.WriteAsync(Encoding.ASCII.GetBytes(
            $"HTTP/1.1 200 OK\r\nContent-Length: {bytes.Length}\r\nConnection: close\r\n\r\n"), token);
        if (stall) await Task.Delay(Timeout.InfiniteTimeSpan, token);
        await stream.WriteAsync(bytes, token);
    }

    private static void Require(MacHostLocalConnection expected, MacHostLocalConnection actual, string name)
    {
        if (expected != actual)
            throw new InvalidOperationException($"{name}: expected {expected}, got {actual}.");
    }
}
