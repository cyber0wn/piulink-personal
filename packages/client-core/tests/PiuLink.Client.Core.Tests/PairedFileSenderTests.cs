using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Text.Json;
using PiuLink.Client.Core.Networking;
using PiuLink.Rendezvous;

internal static class PairedFileSenderTests
{
    internal static async Task VerifyInviteFileRoute()
    {
        foreach (var (fields, expected) in new (string, int?)[]
        {
            ("""{"fileTransferPort":53184}""", 53184),
            ("""{}""", null),
            ("""{"fileTransferPort":48012}""", null),
            ("""{"fileTransferPort":"53184"}""", null),
            ("""{"fileTransferPort":65536}""", null)
        })
        {
            using var ready = JsonDocument.Parse(fields);
            if (DirectInviteClient.ReadFileTransferPort(ready.RootElement) != expected)
                throw new Exception("The sidecar event did not constrain the local upload port.");
        }

        var endpoint = new HostEndpoint("127.0.0.1", HostEndpoint.DefaultSunshineHttpPort);
        var invite = new HostInvite(new string('a', 64), Guid.NewGuid());
        // A loopback endpoint or saved invitation cannot replace an active, matching sidecar.
        await RequiresReconnection(() => PairedFileSender.GetInviteRouteAsync(endpoint, invite.Link, default));
        using var closed = new CancellationTokenSource();
        var route = new PairedFileSender.InviteRoute(invite.HostId, endpoint, 53184, [], closed.Token);
        closed.Cancel();
        await RequiresReconnection(() => route.ConnectAsync("Test device", default));
    }

    internal static async Task VerifyDirectFileRouteUsesSelectedHost()
    {
        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        var endpoint = new HostEndpoint("127.0.0.1", ((IPEndPoint)listener.LocalEndpoint).Port);
        var reply = Task.Run(async () =>
        {
            using var connection = await listener.AcceptTcpClientAsync(deadline.Token);
            await using var stream = connection.GetStream();
            using var reader = new StreamReader(stream);
            if (await reader.ReadLineAsync(deadline.Token) != "GET /serverinfo HTTP/1.1")
                throw new Exception("File transfer did not query the selected GameStream endpoint.");
            while (await reader.ReadLineAsync(deadline.Token) is { Length: > 0 }) { }
            const string body = "<root status_code='200'/>";
            var response = $"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {body.Length}\r\n\r\n{body}";
            await stream.WriteAsync(Encoding.ASCII.GetBytes(response), deadline.Token);
        });
        try
        {
            using var sender = await PairedFileSender.ConnectAsync(endpoint, "Test device", deadline.Token);
            throw new Exception("A missing host identity must prevent file transfers.");
        }
        catch (IOException error) when (error.Message == "Host did not advertise a device identity.")
        {
            await reply;
        }
    }

    private static async Task RequiresReconnection(Func<Task> connect)
    {
        try { await connect(); }
        catch (IOException error) when (error.Message.Contains("邀请连接已断开", StringComparison.Ordinal)) { return; }
        throw new Exception("A missing or closed invite route did not require reconnection.");
    }
}
