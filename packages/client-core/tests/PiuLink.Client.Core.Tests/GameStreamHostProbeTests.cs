using System.Net;
using System.Net.Security;
using System.Net.Sockets;
using System.Security.Authentication;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using PiuLink.Client.Core.Networking;
using PiuLink.Client.Core.Streaming;
using PiuLink.Rendezvous;

internal static class GameStreamHostProbeTests
{
    public static async Task Run()
    {
        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(15));
        CancellationToken token = deadline.Token;
        using var clientKey = RSA.Create(2048);
        using var serverKey = RSA.Create(2048);
        using var clientCertificate = Certificate("Probe client", clientKey);
        using var serverCertificate = Certificate("Probe host", serverKey);
        using var discovery = new TcpListener(IPAddress.Loopback, 0);
        using var secured = new TcpListener(IPAddress.Loopback, 0);
        discovery.Start();
        secured.Start();
        var endpoint = new HostEndpoint("127.0.0.1", ((IPEndPoint)discovery.LocalEndpoint).Port);
        int httpsPort = ((IPEndPoint)secured.LocalEndpoint).Port;
        string hostId = Guid.NewGuid().ToString("D");

        async Task Announce()
        {
            using var connection = await discovery.AcceptTcpClientAsync(token);
            using var stream = connection.GetStream();
            await Response(stream, "GET /serverinfo ",
                $"<root status_code=\"200\"><uniqueid>{hostId}</uniqueid><HttpsPort>{httpsPort}</HttpsPort><PiuLinkDeviceAccess>1</PiuLinkDeviceAccess></root>", token);
        }

        var publicServer = Announce();
        var unpaired = await GameStreamHostProbe.ReadAsync(endpoint, _ => (null, null), token);
        await publicServer;
        if (unpaired is not { Ok: false, Paired: false, DeviceAccess: "required", Error: "not_paired", Apps.Count: 0 } || secured.Pending())
            throw new Exception("No TLS or authorization may be attempted for an unpaired probe.");

        async Task ServePaired()
        {
            foreach (var (path, body) in new[]
            {
                ("serverinfo", $"<uniqueid>{hostId}</uniqueid><PairStatus>1</PairStatus><hostname>Fixture Host</hostname><PiuLinkDeviceAccess>1</PiuLinkDeviceAccess>"),
                ("applist", "<App><ID>1</ID><AppTitle>Desktop</AppTitle></App><App><ID>2</ID><AppTitle>Editor</AppTitle></App>")
            })
            {
                using var connection = await secured.AcceptTcpClientAsync(token);
                using var stream = new SslStream(connection.GetStream(), false, (_, peer, _, _) =>
                    peer?.GetRawCertData().AsSpan().SequenceEqual(clientCertificate.RawData) == true);
                await stream.AuthenticateAsServerAsync(new SslServerAuthenticationOptions
                {
                    ServerCertificate = serverCertificate,
                    ClientCertificateRequired = true,
                    CertificateRevocationCheckMode = X509RevocationMode.NoCheck
                }, token);
                await Response(stream, $"GET /{path}?", $"<root status_code=\"200\">{body}</root>", token);
            }
        }

        publicServer = Announce();
        var pairedServer = ServePaired();
        var paired = await GameStreamHostProbe.ReadAsync(endpoint, id =>
        {
            if (id != hostId) throw new Exception("Probe loaded credentials for a different host.");
            using var fromPem = X509Certificate2.CreateFromPem(clientCertificate.ExportCertificatePem(), clientKey.ExportPkcs8PrivateKeyPem());
            return (new X509Certificate2(fromPem.Export(X509ContentType.Pkcs12), "", X509KeyStorageFlags.Exportable),
                serverCertificate.RawData);
        }, token);
        await Task.WhenAll(publicServer, pairedServer);
        if (paired is not { Ok: true, Paired: true, Host: "Fixture Host", DeviceAccess: "enrolled", Error: null } ||
            !paired.Apps.SequenceEqual(new[] { "Desktop", "Editor" }))
            throw new Exception("Expected the paired and pinned read-only app list.");

        var qt = new Dictionary<string, string>
        {
            ["hosts/1/uuid"] = hostId, ["hosts/1/srvcert"] = serverCertificate.ExportCertificatePem(),
            ["hosts/1/manualaddress"] = endpoint.Host, ["hosts/1/manualport"] = endpoint.Port.ToString(),
            ["hosts/size"] = "1"
        };
        if (UnixQtIdentity.FindPairedHost(qt, endpoint) != Guid.Parse(hostId) ||
            UnixQtIdentity.FindPairedHost(qt, endpoint with { Port = endpoint.Port == 65535 ? 65534 : endpoint.Port + 1 }) != null)
            throw new Exception("Legacy Qt recovery must bind the exact stored host and port.");
        qt["hosts/2/uuid"] = Guid.NewGuid().ToString("D");
        qt["hosts/2/srvcert"] = qt["hosts/1/srvcert"];
        qt["hosts/2/manualaddress"] = qt["hosts/1/manualaddress"];
        qt["hosts/2/manualport"] = qt["hosts/1/manualport"];
        if (UnixQtIdentity.FindPairedHost(qt, endpoint) is not null)
            throw new Exception("An ambiguous legacy Qt endpoint must not choose a host identity.");

        (X509Certificate2, byte[]?) ReadIdentity(string id)
        {
            if (id != hostId) throw new Exception("Looked up credentials for a different host.");
            using var fromPem = X509Certificate2.CreateFromPem(clientCertificate.ExportCertificatePem(), clientKey.ExportPkcs8PrivateKeyPem());
            return (new X509Certificate2(fromPem.Export(X509ContentType.Pkcs12), "", X509KeyStorageFlags.Exportable),
                serverCertificate.RawData);
        }

        async Task ServeSinglePairedRoute()
        {
            using var connection = await secured.AcceptTcpClientAsync(token);
            using var stream = new SslStream(connection.GetStream(), false, (_, peer, _, _) =>
                peer?.GetRawCertData().AsSpan().SequenceEqual(clientCertificate.RawData) == true);
            await stream.AuthenticateAsServerAsync(new SslServerAuthenticationOptions
            {
                ServerCertificate = serverCertificate, ClientCertificateRequired = true,
                CertificateRevocationCheckMode = X509RevocationMode.NoCheck,
            }, token);
            await Response(stream, "GET /serverinfo?", $"<root status_code=\"200\"><uniqueid>{hostId}</uniqueid><PairStatus>1</PairStatus></root>", token);
        }

        publicServer = Announce();
        pairedServer = ServeSinglePairedRoute();
        var id = await GameStreamSessionControl.VerifyPairedRouteAsync(endpoint, Guid.Parse(hostId),
            DeviceAccessProtocol.HostKey(serverCertificate), ReadIdentity, token);
        await Task.WhenAll(publicServer, pairedServer);
        if (id != Guid.Parse(hostId) || secured.Pending()) throw new Exception("Expected one pinned, authenticated read-only endpoint verification.");

        foreach (var identity in new[] { (Guid.NewGuid(), DeviceAccessProtocol.HostKey(serverCertificate)),
            (Guid.Parse(hostId), new string('0', 64)) })
        {
            publicServer = Announce();
            try
            {
                await GameStreamSessionControl.VerifyPairedRouteAsync(endpoint, identity.Item1, identity.Item2, ReadIdentity, token);
                throw new Exception("Accepted a changed UUID or host key.");
            }
            catch (AuthenticationException) { }
            await publicServer;
            if (secured.Pending()) throw new Exception("Contacted a TLS endpoint after the identity failed verification.");
        }

        using var renewedCertificate = Certificate("Renewed host with the original key", serverKey);
        async Task OfferUnpinnedCertificate()
        {
            using var connection = await secured.AcceptTcpClientAsync(token);
            using var stream = new SslStream(connection.GetStream(), false);
            try { await stream.AuthenticateAsServerAsync(new SslServerAuthenticationOptions { ServerCertificate = renewedCertificate }, token); }
            catch (Exception error) when (error is AuthenticationException or IOException) { }
        }
        publicServer = Announce();
        pairedServer = OfferUnpinnedCertificate();
        try
        {
            await GameStreamSessionControl.VerifyPairedRouteAsync(endpoint, Guid.Parse(hostId),
                DeviceAccessProtocol.HostKey(serverCertificate), ReadIdentity, token);
            throw new Exception("A renewed certificate with the same SPKI replaced the paired certificate pin.");
        }
        catch (HttpRequestException error) when (error.HttpRequestError == HttpRequestError.SecureConnectionError) { }
        await Task.WhenAll(publicServer, pairedServer);
    }

    public static async Task MicrophoneLoopback()
    {
        await MicrophoneLoopback(null);
        await MicrophoneLoopback(null, backend: "usbip");
    }

    public static async Task MicrophoneLoopback(Stream? recorded, bool linuxPulse = false, string backend = "auto")
    {
        if (linuxPulse && (!OperatingSystem.IsLinux() || Environment.GetEnvironmentVariable("PULSE_SOURCE") != "fixture_output.monitor" ||
            Environment.GetEnvironmentVariable("PULSE_SERVER")?.StartsWith("unix:/var/tmp/piulink-client-pulse.", StringComparison.Ordinal) != true))
            throw new InvalidOperationException("This test requires the isolated virtual audio source.");
        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        var token = deadline.Token;
        using var clientKey = RSA.Create(2048);
        using var serverKey = RSA.Create(2048);
        using var clientCert = Certificate("Fixture mic client", clientKey);
        using var serverCert = Certificate("Fixture mic host", serverKey);
        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        int port = ((IPEndPoint)listener.LocalEndpoint).Port;
        string lease = Guid.NewGuid().ToString("D");
        const string device = "Fixture microphone";
        byte[] samples = new byte[6 * 640];
        for (int i = 0; i < samples.Length; i++) samples[i] = (byte)(i % 127);
        int acceptedFrames = 0;
        int toneFrames = 0;
        using var stop = CancellationTokenSource.CreateLinkedTokenSource(token);
        async Task Host()
        {
            using var socket = await listener.AcceptTcpClientAsync(token);
            using var tls = new SslStream(socket.GetStream(), false, (_, peer, _, _) =>
                peer?.GetRawCertData().AsSpan().SequenceEqual(clientCert.RawData) == true);
            await tls.AuthenticateAsServerAsync(new SslServerAuthenticationOptions
            {
                ServerCertificate = serverCert, ClientCertificateRequired = true,
                CertificateRevocationCheckMode = X509RevocationMode.NoCheck
            }, token);
            using var reader = new StreamReader(tls, Encoding.ASCII, leaveOpen: true);
            if (await reader.ReadLineAsync(token) != "GET /v1/microphone HTTP/1.1") throw new Exception("Missing microphone upgrade.");
            var headers = new List<string>();
            while (await reader.ReadLineAsync(token) is { Length: > 0 } line) headers.Add(line);
            if (!headers.Contains("X-PiuLink-Session: " + lease) || !headers.Contains("Upgrade: piulink-microphone-v1"))
                throw new Exception("Missing active lease or protocol.");
            if (headers.Contains("X-PiuLink-Microphone-Backend: usbip") != (backend == "usbip")) throw new Exception("Unexpected microphone backend request.");
            await tls.WriteAsync(Encoding.ASCII.GetBytes("HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: piulink-microphone-v1\r\n" +
                (backend == "usbip" ? "X-PiuLink-Microphone-Backend: usbip\r\n" : "") + "X-PiuLink-Input: " +
                Convert.ToBase64String(Encoding.UTF8.GetBytes(device)) + "\r\n\r\n"), token);
            byte[] incoming = new byte[640];
            for (int i = 0; linuxPulse ? toneFrames < 6 || i % 5 != 1 : i < 6; i++)
            {
                await tls.ReadExactlyAsync(incoming, token);
                if (linuxPulse)
                {
                    double re = 0, im = 0, energy = 0;
                    for (int n = 0; n < 320; n++)
                    {
                        var value = System.Buffers.Binary.BinaryPrimitives.ReadInt16LittleEndian(incoming.AsSpan(n * 2, 2));
                        var phase = 2 * Math.PI * 500 * n / 16000;
                        re += value * Math.Cos(phase);
                        im += value * Math.Sin(phase);
                        energy += (double)value * value;
                    }
                    if (energy > 320 * 1000.0 * 1000 && (re * re + im * im) / (160 * energy) > .98) toneFrames++;
                }
                else if (!incoming.AsSpan().SequenceEqual(samples.AsSpan(i * 640, 640))) throw new Exception("Changed microphone frame.");
                Volatile.Write(ref acceptedFrames, i + 1);
                if (i % 5 == 0) await tls.WriteAsync(new byte[] { 1 }, token);
            }
            if (linuxPulse) stop.Cancel();
        }
        var host = Host();
        using var control = new GameStreamSessionControl(new HostEndpoint("127.0.0.1", 47989), Guid.NewGuid().ToString(), null,
            new HttpClient(QtCompanionIdentity.CreateHandler(clientCert, serverCert.RawData)), port);
        using var companion = new HostCompanionClient();
        using var capture = recorded ?? new MemoryStream(samples);
        int acks = 0;
        try
        {
            void Acknowledged(string name)
            {
                if (name != device || Volatile.Read(ref acceptedFrames) < 1) throw new Exception("Reported sharing before the Host acknowledged.");
                acks++;
            }
            if (linuxPulse) await companion.StreamLinuxMicrophoneAsync(control, lease, Acknowledged, stop.Token, backend);
            else await companion.StreamMicrophoneAsync(control, lease, capture, Acknowledged, token, backend);
        }
        catch (Exception) when (linuxPulse && stop.IsCancellationRequested && !token.IsCancellationRequested) { }
        catch (EndOfStreamException) when (!linuxPulse) { }
        await host;
        if (acks != 1 || (linuxPulse ? toneFrames < 6 : acceptedFrames != 6)) throw new Exception("Missing acknowledged PCM frames.");
    }

    private static X509Certificate2 Certificate(string name, RSA key)
    {
        var request = new CertificateRequest($"CN={name}", key, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1);
        request.CertificateExtensions.Add(new X509KeyUsageExtension(X509KeyUsageFlags.DigitalSignature | X509KeyUsageFlags.KeyEncipherment, false));
        using var created = request.CreateSelfSigned(DateTimeOffset.UtcNow.AddMinutes(-1), DateTimeOffset.UtcNow.AddDays(1));
        return new X509Certificate2(created.Export(X509ContentType.Pkcs12), "", X509KeyStorageFlags.Exportable);
    }

    private static async Task Response(Stream stream, string expectedRequest, string body, CancellationToken token)
    {
        using var reader = new StreamReader(stream, Encoding.ASCII, leaveOpen: true);
        if ((await reader.ReadLineAsync(token))?.StartsWith(expectedRequest, StringComparison.Ordinal) != true)
            throw new Exception("The probe attempted an unexpected request.");
        while (await reader.ReadLineAsync(token) is { Length: > 0 }) { }
        byte[] payload = Encoding.UTF8.GetBytes(body);
        byte[] headers = Encoding.ASCII.GetBytes($"HTTP/1.1 200 OK\r\nContent-Length: {payload.Length}\r\nConnection: close\r\n\r\n");
        await stream.WriteAsync(headers, token);
        await stream.WriteAsync(payload, token);
    }
}
