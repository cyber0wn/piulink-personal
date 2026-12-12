using System.Buffers.Binary;
using System.Net;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Text.Json;
using Microsoft.Win32;
using PiuLink.Host.Core.Diagnostics;
using PiuLink.Host.Services;

internal static class TransferSecurityTests
{
    public static async Task RunAsync()
    {
        var inbox = Directory.CreateTempSubdirectory("PiuLinkTransferTest-");
        try {
            string Commit(byte value) {
                var temp = Path.Combine(inbox.FullName, Guid.NewGuid().ToString("N"));
                File.WriteAllBytes(temp, [value]);
                return FileTransferServer.CommitUnique(temp, inbox.FullName, "report.bin");
            }
            var saved = Commit(1);
            var copies = await Task.WhenAll(Enumerable.Range(0, 4).Select(_ => Task.Run(() => Commit(1))));
            Check(copies.All(file => file == saved), "Concurrent retries saved multiple copies");
            var changed = Commit(2);
            Check(saved != changed && Commit(2) == changed && inbox.GetFiles().Length == 2, "Same-name content collision");
            Console.WriteLine("PASS concurrent retries, lost confirmation and same-name files with different contents.");
        } finally { inbox.Delete(recursive: true); }
        using var host = CreateCertificate("Test Host");
        using var phone = CreateCertificate("Test Phone");
        var phoneId = FileTransferTls.Fingerprint(phone);
        var hostId = FileTransferTls.Fingerprint(host);
        const string device = "android-fixture";
        var path = @"Software\ATIPiu Labs\PiuLink Transfer Tests\" + Guid.NewGuid().ToString("N");
        try
        {
            var store = new FileTransferPairingStore(path);
            var oldToken = Convert.ToBase64String(RandomNumberGenerator.GetBytes(32));
            const string oldAddress = "192.0.2.27";
            var legacy = new FileTransferPairingStore.Peer(device, "Legacy", oldAddress,
                Convert.ToBase64String(ProtectedData.Protect(Encoding.UTF8.GetBytes(oldToken), null, DataProtectionScope.CurrentUser)));
            using (var key = Registry.CurrentUser.CreateSubKey(path))
                key.SetValue("FileTransferPeers", JsonSerializer.Serialize(new[] { legacy }));
            bool Trusted(string fingerprint) => fingerprint == phoneId || fingerprint == hostId;
            var request = new FileTransferPairRequest(device, "Phone", null, "127.0.0.1", true, phoneId);
            Check(store.Bind(request, _ => false) is null, "Unpaired certificate obtained transfer access");
            var first = store.Bind(request, Trusted);
            Check(first is not null && first != oldToken && store.Validate(device, first, phoneId), "Trusted first upload");
            var fresh = store.Peers().Single(p => p.CertificateFingerprint == phoneId);
            Check(fresh.Address.Length == 0 && !FileTransferPairingStore.ReceiverAddresses(fresh).Any()
                && store.Peers().Contains(legacy), "Tunnel-only pairing should retain authorization without a receiver address");
            Check(store.Bind(request with { RemoteAddress = "192.0.2.28", RefreshOnly = false }, Trusted) == first, "LAN refresh after P2P changed token");
            Check(store.Bind(request with { RemoteAddress = "::ffff:127.0.0.1" }, Trusted) == first, "P2P refresh changed a valid transfer token");
            var refreshed = store.Peers().Single(p => p.CertificateFingerprint == phoneId);
            Check(refreshed.Address == "192.0.2.28" && refreshed.Addresses!.SequenceEqual(["192.0.2.28"]),
                "P2P refresh replaced or polluted the direct receiver route");
            var stale = refreshed with { Address = "::1", Addresses = ["127.0.0.1", "192.0.2.28", "::ffff:192.0.2.28"] };
            Check(FileTransferPairingStore.ReceiverAddresses(stale).SequenceEqual(["192.0.2.28"]),
                "Existing records must discard self addresses and deduplicate mapped IPv4");
            var second = store.Bind(request with { CertificateFingerprint = hostId, DeviceName = "Other fixture", Token = oldToken }, Trusted);
            Check(store.Peers().Single(p => p.CertificateFingerprint == hostId).Addresses!.Contains(oldAddress), "Proven legacy address lost");
            Check(second is not null && first != second && !store.Validate(device, first!, hostId) &&
                store.Validate(device, second, hostId) && store.Peers().Count == 2, "Device ID collision");
            Check(refreshed.ReceiverPort is null && store.Peers().Single(p => p.CertificateFingerprint == hostId).ReceiverPort is null,
                "Android receiver port remains the default when omitted");
            Check(store.Bind(request with { ReceiverPort = 48013 }, Trusted) == first &&
                store.Bind(request, Trusted) == first &&
                store.Peers().Single(p => p.CertificateFingerprint == phoneId).ReceiverPort == 48013,
                "Desktop receiver port survives an ordinary upload authorization refresh");
            bool DirectoryAdvertised() => store.Peers().Single(p => p.CertificateFingerprint == phoneId).DirectoryV1;
            Check(store.Bind(request with { DirectoryV1 = true }, Trusted) == first && !DirectoryAdvertised(),
                "Directory capability requires explicit receiver registration");
            Check(store.Bind(request with { ReceiverPort = 48013, DirectoryV1 = true }, Trusted) == first &&
                DirectoryAdvertised() && store.Bind(request, Trusted) == first && DirectoryAdvertised(),
                "Directory capability survives ordinary file upload authorization");
            Check(store.Bind(request with { ReceiverPort = 48013 }, Trusted) == first && !DirectoryAdvertised(),
                "A newly registered legacy receiver only accepts regular files");
            try
            {
                store.Bind(request with { ReceiverPort = 22 }, Trusted);
                throw new InvalidOperationException("Unexpected receiver port was accepted");
            }
            catch (ArgumentException) { }
            var peer = store.Peers().Single(p => p.CertificateFingerprint == phoneId);
            await TransferAsync(host, phone, peer, store, reverse: false);
            await TransferAsync(host, phone, peer, store, reverse: true);
            await RejectPeerAsync(host, phone, wrongCertificate: true);
            await RejectPeerAsync(host, phone, wrongCertificate: false);
            store.RemoveByCertificate(phoneId.ToLowerInvariant());
            store.RemoveByCertificate(phoneId);
            Check(store.Peers().Count == 1 && !store.Validate(device, first!, phoneId)
                && store.Validate(device, second!, hostId), "Removal crossed certificate identities");
            Check(store.Bind(request, isStillPaired: _ => false) is null, "Delayed refresh after removal");
            Console.WriteLine("PASS idempotent removal with a shared device ID and delayed refresh");
            Console.WriteLine("PASS transfer TLS refuses mismatched and removed peer certificates");
            Console.WriteLine("PASS encrypted file payload and save acknowledgement in both TLS roles");
            Console.WriteLine("PASS trusted first upload without approval, LAN/P2P refresh and proven legacy migration");
        }
        finally { Registry.CurrentUser.DeleteSubKeyTree(path, throwOnMissingSubKey: false); }
    }

    internal static async Task RunDirectoryAsync()
    {
        Check(DirectoryFileTransfer.IsAvailable, "The current Rust archive DLL was not supplied.");
        var scratch = Directory.CreateTempSubdirectory("PiuLinkDirectoryHostTests-");
        try
        {
            var source = scratch.CreateSubdirectory("原始资料");
            var nested = source.CreateSubdirectory("记录").CreateSubdirectory("附件");
            source.CreateSubdirectory("空文件夹");
            var binary = RandomNumberGenerator.GetBytes(196_619);
            await File.WriteAllBytesAsync(Path.Combine(nested.FullName, "会议.bin"), binary);
            await File.WriteAllTextAsync(Path.Combine(source.FullName, "会议.bin"), "top-level name remains distinct");
            var archive = Path.Combine(scratch.FullName, "directory.pdir");
            var inbox = scratch.CreateSubdirectory("inbox");
            using var log = new LocalLog(scratch.CreateSubdirectory("logs").FullName);
            using var sender = CreateCertificate("Directory Test Device");
            using var receiver = CreateCertificate("Directory Test Host");
            var senderPin = FileTransferTls.Fingerprint(sender);
            var receiverPin = FileTransferTls.Fingerprint(receiver);
            const string device = "windows-directory-test";
            var secret = Convert.ToBase64String(RandomNumberGenerator.GetBytes(32));
            using var stop = new CancellationTokenSource(TimeSpan.FromSeconds(30));
            var ct = stop.Token;
            int remainingApprovals = int.MaxValue;
            using var server = new FileTransferServer(
                (id, token, pin) => id == device && token == secret && pin == senderPin &&
                    Interlocked.Decrement(ref remainingApprovals) >= 0,
                log, cert => cert is not null && FileTransferTls.Fingerprint(cert) == senderPin,
                () => new X509Certificate2(receiver), inbox.FullName, useIpv6: false);
            Check(server.Start(IPAddress.Loopback, 0) && server.BoundEndpoint is not null, "Failed to bind an isolated receiver.");

            var bytes = DirectoryFileTransfer.Pack(source.FullName, archive, ct);
            Check(bytes > binary.Length && new FileInfo(archive).Length == bytes, "The actual Rust DLL did not write the directory archive.");
            await using var archiveStream = File.OpenRead(archive);
            await Send(archiveStream, "已收目录", true);
            archiveStream.Position = 0;
            await Send(archiveStream, "已收目录", true);
            foreach (var name in new[] { "已收目录", "已收目录 (2)" })
            {
                var root = Path.Combine(inbox.FullName, name);
                var nestedBytes = await File.ReadAllBytesAsync(Path.Combine(root, "记录", "附件", "会议.bin"), ct);
                Check(binary.SequenceEqual(nestedBytes), "Directory ACK did not preserve the nested file bytes.");
                Check(await File.ReadAllTextAsync(Path.Combine(root, "会议.bin"), ct) == "top-level name remains distinct",
                    "Two files with the same basename in different directories were conflated.");
                Check(Directory.Exists(Path.Combine(root, "空文件夹")), "An empty folder was discarded.");
            }

            archiveStream.Position = 0;
            await Send(archiveStream, "普通归档.pdir", false);
            Check(File.Exists(Path.Combine(inbox.FullName, "普通归档.pdir")) && !Directory.Exists(Path.Combine(inbox.FullName, "普通归档.pdir")),
                "A legacy ordinary file must never be unpacked as a directory.");
            foreach (bool directory in new[] { false, true })
            {
                // Initial transfer approval remains valid; final commit approval has been revoked.
                Interlocked.Exchange(ref remainingApprovals, 1);
                archiveStream.Position = 0;
                var name = directory ? "撤销的目录" : "撤销的文件";
                await Rejected(() => Send(archiveStream, name, directory));
                Check(!File.Exists(Path.Combine(inbox.FullName, name)) && !Directory.Exists(Path.Combine(inbox.FullName, name)),
                    "Revoked authorization published a transfer.");
            }
            Interlocked.Exchange(ref remainingApprovals, int.MaxValue);
            Console.WriteLine("PASS revoked file and directory commit permissions leave no destination and return no success ACK.");
            await using var malformed = new MemoryStream([1, 2, 3, 4]);
            await Rejected(() => Send(malformed, "拒绝无效目录", true));
            archiveStream.Position = 0;
            await Rejected(() => Send(archiveStream, "../escape", true));
            Check(inbox.GetDirectories().Select(path => path.Name).Order().SequenceEqual(new[] { "已收目录", "已收目录 (2)" }.Order()) &&
                !Directory.Exists(Path.Combine(scratch.FullName, "escape")), "Rejected folders left a partial result or escaped the receipt location.");
            Console.WriteLine("PASS actual Windows Host pinned mTLS directory protocol, Rust FFI archive save/ACK, nested Chinese filenames, empty folders, unique collision suffixes, legacy ordinary archive bytes and negative ACKs.");

            Task Send(Stream input, string name, bool directory) =>
                FileTransferSender.SendToPeerAsync(input, input.Length, name, device, secret, receiverPin, [], sender,
                    cert => cert is not null && FileTransferTls.Fingerprint(cert) == receiverPin,
                    ct, tunnelPorts: [server.BoundEndpoint!.Port], directory: directory);
        }
        finally { scratch.Delete(recursive: true); }

        static async Task Rejected(Func<Task> action)
        {
            try { await action(); }
            catch (IOException error) when (error.Message.Contains("对方拒绝", StringComparison.Ordinal)) { return; }
            throw new InvalidOperationException("An invalid directory envelope received a success acknowledgement.");
        }
    }

    private static async Task TransferAsync(X509Certificate2 host, X509Certificate2 phone,
        FileTransferPairingStore.Peer peer, FileTransferPairingStore store, bool reverse)
    {
        var sender = reverse ? phone : host;
        var receiver = reverse ? host : phone;
        var expectedSender = FileTransferTls.Fingerprint(sender);
        var expectedReceiver = FileTransferTls.Fingerprint(receiver);
        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(15));
        var ct = deadline.Token;
        var payload = RandomNumberGenerator.GetBytes(256 * 1024 + 17);
        const string filename = "双向回归.bin";
        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var receive = ReceiveAsync();
        using var input = new MemoryStream(payload);
        await Task.WhenAll(receive, FileTransferSender.SendToPeerAsync(input, input.Length, filename,
            peer.DeviceId, FileTransferPairingStore.Token(peer), expectedReceiver, [], sender,
            cert => cert is not null && FileTransferTls.Fingerprint(cert) == expectedReceiver,
            ct, tunnelPorts: [((IPEndPoint)listener.LocalEndpoint).Port]));

        async Task ReceiveAsync()
        {
            using var accepted = await listener.AcceptTcpClientAsync(ct);
            await using var incoming = FileTransferTls.Create(accepted.GetStream(), null,
                cert => cert is not null && FileTransferTls.Fingerprint(cert) == expectedSender);
            await FileTransferTls.AcceptAsync(incoming, receiver, ct);
            Check(incoming.IsMutuallyAuthenticated && incoming.IsEncrypted, "Mutual TLS");
            var header = new byte[22];
            await incoming.ReadExactlyAsync(header, ct);
            Check(header.AsSpan(0, 8).SequenceEqual("PIULINK1"u8), "Magic");
            async Task<string> ReadField(int offset) {
                var field = new byte[BinaryPrimitives.ReadUInt16BigEndian(header.AsSpan(offset))];
                await incoming.ReadExactlyAsync(field, ct);
                return Encoding.UTF8.GetString(field);
            }
            var deviceId = await ReadField(8);
            var token = await ReadField(10);
            Check(store.Validate(deviceId, token, peer.CertificateFingerprint!), "Bound credentials");
            Check(await ReadField(12) == filename && BinaryPrimitives.ReadInt64BigEndian(header.AsSpan(14)) == payload.Length, "File metadata");
            var received = new byte[payload.Length];
            await incoming.ReadExactlyAsync(received, ct);
            Check(SHA256.HashData(payload).AsSpan().SequenceEqual(SHA256.HashData(received)), "Saved bytes differ");
            await incoming.WriteAsync(new byte[] { 1 }, ct);
            await incoming.FlushAsync(ct);
        }
    }

    private static async Task RejectPeerAsync(X509Certificate2 host, X509Certificate2 phone, bool wrongCertificate)
    {
        using var stop = new CancellationTokenSource(TimeSpan.FromSeconds(8));
        var token = stop.Token;
        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var accepting = AcceptAsync();
        using var client = new TcpClient();
        await client.ConnectAsync(IPAddress.Loopback, ((IPEndPoint)listener.LocalEndpoint).Port, token);
        var pin = FileTransferTls.Fingerprint(wrongCertificate ? host : phone);
        using (var connection = FileTransferTls.Create(client.GetStream(), pin, _ => wrongCertificate))
        {
            try
            {
                await FileTransferTls.ConnectAsync(connection, host, "localhost", token);
                throw new InvalidOperationException("Transfer started with an untrusted peer");
            }
            catch (System.Security.Authentication.AuthenticationException) { }
        }
        await accepting;

        async Task AcceptAsync()
        {
            using var socket = await listener.AcceptTcpClientAsync(token);
            using var incoming = FileTransferTls.Create(socket.GetStream(), FileTransferTls.Fingerprint(host), _ => true);
            try { await FileTransferTls.AcceptAsync(incoming, phone, token); }
            catch (Exception error) when (error is IOException or System.Security.Authentication.AuthenticationException) { }
        }
    }

    private static X509Certificate2 CreateCertificate(string name)
    {
        using var key = RSA.Create(2048);
        using var cert = new CertificateRequest("CN=" + name, key, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1)
            .CreateSelfSigned(DateTimeOffset.UtcNow.AddMinutes(-1), DateTimeOffset.UtcNow.AddHours(1));
        return new X509Certificate2(cert.Export(X509ContentType.Pkcs12), (string?)null, X509KeyStorageFlags.UserKeySet);
    }

    private static void Check(bool condition, string message) {
        if (!condition) throw new InvalidOperationException(message);
    }
}
