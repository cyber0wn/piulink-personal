using System.Buffers.Binary;
using System.Net;
using System.Net.Http.Json;
using System.Net.Sockets;
using System.Security.Authentication;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Text.Json;
using PiuLink.Client.Core.Networking;
using PiuLink.Host.Services;

internal static class WindowsClientTransferTests
{
    public static async Task RunAsync()
    {
        await VerifyRouteAsync(useTunnel: false);
        await VerifyRouteAsync(useTunnel: true);
    }

    private static async Task VerifyRouteAsync(bool useTunnel)
    {
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(35));
        var token = timeout.Token;
        using var host = Certificate("Transfer fixture Host");
        using var unexpected = Certificate("Invalid Transfer fixture Host");
        using var desktop = Certificate("Transfer fixture Windows Client");
        using var outbound = new TcpListener(IPAddress.Loopback, 0);
        outbound.Start();
        using var standard = TcpListener.Create(PairedFileTransfer.StandardPort);
        standard.ExclusiveAddressUse = true;
        // The installed Host may already own this port. Never reconfigure it from a client test.
        try { standard.Start(); }
        catch (SocketException error) when (error.SocketErrorCode is SocketError.AddressAlreadyInUse or SocketError.AccessDenied) { }

        using var inbox = new TemporaryFolder();
        using var source = new TemporaryFolder();
        var fileName = "合成文件.bin";
        var local = Path.Combine(source.Directory.FullName, fileName);
        var payload = RandomNumberGenerator.GetBytes(256 * 1024 + 111);
        await File.WriteAllBytesAsync(local, payload, token);
        var port = ((IPEndPoint)outbound.LocalEndpoint).Port;
        var secret = Convert.ToBase64String(RandomNumberGenerator.GetBytes(32));
        var binding = new TransferPairStub(useTunnel ? PairedFileTransfer.StandardPort : port, secret, echoReceiver: !useTunnel);
        var tunnel = useTunnel ? new DirectInviteClient.FileRoute(port, CanReceive: true) : null;
        await using var client = new PairedFileTransfer(new HostEndpoint("127.0.0.1", 47989), desktop, host.RawData,
            new HttpClient(binding), tunnel);
        var clientPin = FileTransferTls.Fingerprint(desktop);
        var queued = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var allowAck = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var server = ReadClientUploadAsync();
        var sending = client.SendAsync([local], token);
        await queued.Task.WaitAsync(token);
        Check(!sending.IsCompleted, "Client reported success before the Host sent its saved acknowledgement");
        allowAck.SetResult();
        await Task.WhenAll(server, sending);
        Console.WriteLine(useTunnel
            ? "PASS Windows Client uses the invitation transfer proxy rather than the advertised Host port"
            : "PASS Windows Client output matches the Host/Android framing over mutual TLS and requires the saved ACK");

        var receipt = new SavedPaths();
        var receiverPort = await client.StartReceiverAsync(inbox.Directory.FullName, receipt, token);
        Check(receiverPort == PairedFileTransfer.DesktopPort && binding.ReceiverPort == receiverPort,
            "Windows Client did not select and register its alternate port with 48012 occupied");
        await SendFromHostAsync(host, secret);
        await SendFromHostAsync(host, secret);
        Check(receipt.Paths.Count == 2 && receipt.Paths.Distinct().Count() == 1 &&
            inbox.Directory.GetFiles().Length == 1 &&
            (await File.ReadAllBytesAsync(receipt.Paths[0], token)).SequenceEqual(payload),
            "The Rust inbox did not acknowledge and deduplicate the Host's saved file");
        await MustRejectAsync(unexpected, secret);
        await MustRejectAsync(host, Convert.ToBase64String(RandomNumberGenerator.GetBytes(32)));
        Check(inbox.Directory.GetFiles().Length == 1, "An unauthorized sender saved a local file");
        Console.WriteLine(useTunnel
            ? "PASS an invitation receiver works with an older pairing response and retains the TLS certificate/token checks"
            : "PASS Host sender reaches the Windows receiver on 48013; Rust saves, acknowledges and deduplicates, and rejects invalid cert/token");

        async Task ReadClientUploadAsync()
        {
            using var accepted = await outbound.AcceptTcpClientAsync(token);
            using var tls = FileTransferTls.Create(accepted.GetStream(), clientPin, _ => true);
            await FileTransferTls.AcceptAsync(tls, host, token);
            Check(tls.IsMutuallyAuthenticated, "Upload TLS is not mutual");
            var header = new byte[22];
            await tls.ReadExactlyAsync(header, token);
            Check(header.AsSpan(0, 8).SequenceEqual("PIULINK1"u8), "Unexpected upload magic");
            Check(BinaryPrimitives.ReadInt64BigEndian(header.AsSpan(14)) == payload.Length, "Unexpected upload size");
            Check(await FieldAsync(8) == binding.DeviceId && await FieldAsync(10) == secret && await FieldAsync(12) == fileName,
                "Transfer authorization or filename did not match");
            var incoming = new byte[payload.Length];
            await tls.ReadExactlyAsync(incoming, token);
            Check(incoming.SequenceEqual(payload), "Windows Client changed the payload");
            queued.SetResult();
            await allowAck.Task.WaitAsync(token);
            await tls.WriteAsync(new byte[] { 1 }, token);

            async Task<string> FieldAsync(int offset)
            {
                var data = new byte[BinaryPrimitives.ReadUInt16BigEndian(header.AsSpan(offset))];
                await tls.ReadExactlyAsync(data, token);
                return Encoding.UTF8.GetString(data);
            }
        }

        async Task SendFromHostAsync(X509Certificate2 sender, string transferSecret)
        {
            using var input = new MemoryStream(payload, writable: false);
            await FileTransferSender.SendToPeerAsync(input, input.Length, fileName, binding.DeviceId!, transferSecret,
                clientPin, useTunnel ? [] : ["127.0.0.1"], sender,
                cert => cert is not null && cert.GetRawCertData().AsSpan().SequenceEqual(desktop.RawData),
                token, tunnelPorts: useTunnel ? [receiverPort] : null, receiverPort: receiverPort);
        }

        async Task MustRejectAsync(X509Certificate2 sender, string transferSecret)
        {
            try { await SendFromHostAsync(sender, transferSecret); }
            catch (Exception error) when (error is IOException or AuthenticationException) { return; }
            throw new InvalidOperationException("Windows receiver accepted an invalid certificate or token");
        }
    }

    private static X509Certificate2 Certificate(string name)
    {
        using var key = RSA.Create(2048);
        using var certificate = new CertificateRequest("CN=" + name, key, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1)
            .CreateSelfSigned(DateTimeOffset.UtcNow.AddMinutes(-1), DateTimeOffset.UtcNow.AddHours(1));
        return new X509Certificate2(certificate.Export(X509ContentType.Pkcs12), (string?)null, X509KeyStorageFlags.UserKeySet);
    }

    private static void Check(bool condition, string message)
    {
        if (!condition) throw new InvalidOperationException(message);
    }

    private sealed class SavedPaths : IProgress<string>
    {
        public List<string> Paths { get; } = [];
        public void Report(string path) => Paths.Add(path);
    }

    private sealed class TemporaryFolder : IDisposable
    {
        public DirectoryInfo Directory { get; } = System.IO.Directory.CreateTempSubdirectory("piulink-transfer-client-");
        public void Dispose() => Directory.Delete(recursive: true);
    }

    private sealed class TransferPairStub(int port, string secret, bool echoReceiver) : HttpMessageHandler
    {
        public string? DeviceId { get; private set; }
        public int? ReceiverPort { get; private set; }

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken token)
        {
            Check(request.Method == HttpMethod.Post && request.RequestUri?.AbsoluteUri == "https://127.0.0.1:48011/v1/transfer/pair",
                "Incorrect transfer pairing endpoint");
            using var body = JsonDocument.Parse(await request.Content!.ReadAsByteArrayAsync(token));
            var json = body.RootElement;
            Check(json.GetProperty("refreshOnly").GetBoolean() && json.GetProperty("transport").GetString() == "tls-v2",
                "Incorrect pairing request");
            DeviceId = json.GetProperty("deviceId").GetString();
            ReceiverPort = json.TryGetProperty("receiverPort", out var value) ? value.GetInt32() : null;
            return new HttpResponseMessage(HttpStatusCode.OK) {
                Content = JsonContent.Create(new {
                    status = "ready", token = secret, port, transport = "tls-v2", receiverPort = echoReceiver ? ReceiverPort : null
                })
            };
        }
    }
}
