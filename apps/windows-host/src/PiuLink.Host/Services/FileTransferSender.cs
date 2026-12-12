using System.IO;
using System.Net.Security;

namespace PiuLink.Host.Services;

internal static partial class FileTransferSender
{
    private static readonly object TunnelRoutesLock = new();
    private static readonly Dictionary<string, List<int>> TunnelRoutes = new(StringComparer.Ordinal);

    internal static void AddTunnelRoute(string fingerprint, int port)
    {
        lock (TunnelRoutesLock)
        {
            if (!TunnelRoutes.TryGetValue(fingerprint, out var routes)) TunnelRoutes[fingerprint] = routes = [];
            routes.Add(port);
        }
    }

    internal static void RemoveTunnelRoute(string fingerprint, int port)
    {
        lock (TunnelRoutesLock)
        {
            if (!TunnelRoutes.TryGetValue(fingerprint, out var routes)) return;
            routes.Remove(port);
            if (routes.Count == 0) TunnelRoutes.Remove(fingerprint);
        }
    }

    public static async Task SendAsync(FileTransferPairingStore.Peer peer, string path, CancellationToken token,
        IProgress<(long Sent, long Total)>? progress = null)
    {
        if (peer.CertificateFingerprint is null)
            throw new IOException("请更新接收设备的 PiuLink，以迁移文件传输授权。");
        peer = new FileTransferPairingStore().Peers().SingleOrDefault(saved => saved.CertificateFingerprint == peer.CertificateFingerprint)
            ?? throw new IOException("此设备的文件传输配对已移除，请在接收设备上重新连接主机。");
        var addresses = FileTransferPairingStore.ReceiverAddresses(peer).ToArray();
        int[] tunnelPorts;
        lock (TunnelRoutesLock)
            tunnelPorts = TunnelRoutes.TryGetValue(peer.CertificateFingerprint!, out var routes) ? routes.ToArray() : [];
        if (addresses.Length == 0 && tunnelPorts.Length == 0)
            throw new IOException("未找到接收路径。请在对方设备启用文件接收，并保持局域网、Tailscale 或 P2P 直连。");
        var name = Path.GetFileName(Path.TrimEndingDirectorySeparator(path));
        if (string.IsNullOrEmpty(name)) throw new IOException("请选择磁盘中的文件或文件夹。");
        var directory = Directory.Exists(path);
        using var identity = PairedDisplaySecurity.LoadServerCertificate();
        if (!directory)
        {
            await SendPathAsync(path).ConfigureAwait(false);
            return;
        }
        if (!peer.DirectoryV1) throw new IOException("接收设备尚未启用目录传输。请在对方更新 PiuLink 并重新开启接收。");
        var scratch = Directory.CreateTempSubdirectory("piulink-folder-");
        var archive = Path.Combine(scratch.FullName, "directory.bin");
        try
        {
            await Task.Run(() => DirectoryFileTransfer.Pack(path, archive, token), token).ConfigureAwait(false);
            await SendPathAsync(archive).ConfigureAwait(false);
        }
        finally
        {
            try { File.Delete(archive); scratch.Delete(); }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException) { }
        }

        async Task SendPathAsync(string source)
        {
            token.ThrowIfCancellationRequested();
            await using var input = new FileStream(source, FileMode.Open, FileAccess.Read, FileShare.Read, 65536, true);
            await SendToPeerAsync(input, input.Length, name, peer.DeviceId, FileTransferPairingStore.Token(peer),
                peer.CertificateFingerprint!, addresses, identity, PairedDisplaySecurity.IsPaired, token, progress,
                tunnelPorts, peer.ReceiverPort ?? FileTransferServer.Port, directory).ConfigureAwait(false);
        }
    }

    internal static Task SendPayloadAsync(SslStream stream, Stream input, long size, string filename,
        FileTransferPairingStore.Peer peer, CancellationToken token, IProgress<(long Sent, long Total)>? progress = null) =>
        SendPayloadAsync(stream, input, size, filename, peer.DeviceId, FileTransferPairingStore.Token(peer), token, progress);
}
