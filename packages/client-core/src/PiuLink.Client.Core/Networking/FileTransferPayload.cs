using System.Diagnostics;
using System.Security.Cryptography;
using System.Text;

namespace PiuLink.Client.Core.Networking;

/// <summary>The PIULINK1 frame used by the Host, Android, and the Windows Client.</summary>
internal static class FileTransferPayload
{
    private static readonly UTF8Encoding Utf8 = new(false, true);
    private const int HeaderSize = 22;
    private const long MaximumSize = 2L * 1024 * 1024 * 1024;
    private static readonly TimeSpan IdleTimeout = TimeSpan.FromMinutes(2);

    internal static bool HasValidTokenLength(string token)
    {
        try { return Utf8.GetByteCount(token) is >= 32 and <= 128; }
        catch (EncoderFallbackException) { return false; }
    }

    internal static byte[] EncodeHeader(string device, string token, string name, long size)
    {
        var deviceBytes = Utf8.GetBytes(device);
        var tokenBytes = Utf8.GetBytes(token);
        var nameBytes = Utf8.GetBytes(name);
        if (size is < 0 or > MaximumSize) throw new IOException("每个文件最大为 2 GiB。");
        try
        {
            if (deviceBytes.Length > 128 || tokenBytes.Length > 128 || nameBytes.Length > 512)
                throw new IOException("文件名或传输授权无效。");
            var header = new byte[HeaderSize + deviceBytes.Length + tokenBytes.Length + nameBytes.Length];
            if (NativeFileTransfer.WriteHeader(header, (nuint)header.Length, (ushort)deviceBytes.Length,
                (ushort)tokenBytes.Length, (ushort)nameBytes.Length, (ulong)size) != 1)
                throw new IOException("文件名或传输授权无效。");
            deviceBytes.CopyTo(header, HeaderSize);
            tokenBytes.CopyTo(header, HeaderSize + deviceBytes.Length);
            nameBytes.CopyTo(header, HeaderSize + deviceBytes.Length + tokenBytes.Length);
            return header;
        }
        finally { CryptographicOperations.ZeroMemory(tokenBytes); }
    }

    internal static async Task SendAsync(Stream output, Stream file, byte[] header, long size, CancellationToken token,
        Action<long, bool>? progress)
    {
        using var idle = CancellationTokenSource.CreateLinkedTokenSource(token);
        var clock = Stopwatch.StartNew();
        try
        {
            idle.CancelAfter(IdleTimeout);
            await output.WriteAsync(header, idle.Token).ConfigureAwait(false);
            progress?.Invoke(0, false);
            await CopyExactlyAsync(file, output, size, idle, remaining => {
                if (remaining != 0 && clock.ElapsedMilliseconds < 200) return;
                progress?.Invoke(size - remaining, false);
                clock.Restart();
            }).ConfigureAwait(false);
            idle.CancelAfter(IdleTimeout);
            await output.FlushAsync(idle.Token).ConfigureAwait(false);
        }
        catch (OperationCanceledException) when (!token.IsCancellationRequested)
        { throw new IOException("传输连续两分钟没有进展，连接已中止。"); }
        var ack = new byte[1];
        idle.CancelAfter(TimeSpan.FromMinutes(3));
        try { await output.ReadExactlyAsync(ack, idle.Token).ConfigureAwait(false); }
        catch (OperationCanceledException) when (!token.IsCancellationRequested)
        { throw new IOException("主机保存结果未知。请检查主机的下载文件夹后再决定是否重试。"); }
        catch (EndOfStreamException)
        { throw new IOException("主机断开连接，未确认保存。请先检查主机的下载文件夹。"); }
        if (ack[0] != 1) throw new IOException("主机拒绝或未能保存该文件。");
        progress?.Invoke(size, true);
    }

    internal static async Task ReceiveAsync(Stream input, string inbox, string device, string secret, CancellationToken token,
        IProgress<string>? saved = null)
    {
        using var idle = CancellationTokenSource.CreateLinkedTokenSource(token);
        using var total = CancellationTokenSource.CreateLinkedTokenSource(token);
        total.CancelAfter(TimeSpan.FromHours(1));
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(idle.Token, total.Token);
        bool committed = false;
        try
        {
            idle.CancelAfter(TimeSpan.FromSeconds(10));
            var (name, size) = await ReadHeaderAsync(input, device, secret, deadline.Token).ConfigureAwait(false);
            using var file = NativeFileTransfer.Open(inbox, name, size);
            var block = new byte[65536];
            ulong remaining = size;
            while (remaining > 0)
            {
                idle.CancelAfter(IdleTimeout);
                var count = await input.ReadAsync(block.AsMemory(0, (int)Math.Min((ulong)block.Length, remaining)),
                    deadline.Token).ConfigureAwait(false);
                if (count == 0) throw new EndOfStreamException("文件传输中断。");
                NativeFileTransfer.Write(file, block, count);
                remaining -= (ulong)count;
            }
            idle.CancelAfter(IdleTimeout);
            deadline.Token.ThrowIfCancellationRequested();
            var path = Path.Combine(inbox, NativeFileTransfer.Commit(file, deadline.Token));
            committed = true;
            saved?.Report(path);
            idle.CancelAfter(TimeSpan.FromSeconds(5));
            await input.WriteAsync(new byte[] { 1 }, deadline.Token).ConfigureAwait(false);
            await input.FlushAsync(deadline.Token).ConfigureAwait(false);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or OperationCanceledException)
        {
            if (!committed && !token.IsCancellationRequested)
            {
                try
                {
                    using var ackTimeout = new CancellationTokenSource(TimeSpan.FromSeconds(2));
                    await input.WriteAsync(new byte[] { 0 }, ackTimeout.Token).ConfigureAwait(false);
                    await input.FlushAsync(ackTimeout.Token).ConfigureAwait(false);
                }
                catch (Exception ackError) when (ackError is IOException or OperationCanceledException) { }
            }
            throw;
        }
    }

    private static async Task<(byte[] Name, ulong Size)> ReadHeaderAsync(Stream input, string device, string secret, CancellationToken token)
    {
        var header = new byte[HeaderSize];
        await input.ReadExactlyAsync(header, token).ConfigureAwait(false);
        var lengths = new ulong[4];
        if (NativeFileTransfer.ReadHeader(header, HeaderSize, lengths) != 1)
            throw new InvalidDataException("无效文件传输头。");
        int deviceLength = (int)lengths[0];
        int tokenLength = (int)lengths[1];
        int nameLength = (int)lengths[2];
        var fields = new byte[deviceLength + tokenLength + nameLength];
        var expectedSecret = Utf8.GetBytes(secret);
        try
        {
            await input.ReadExactlyAsync(fields, token).ConfigureAwait(false);
            if (!fields.AsSpan(0, deviceLength).SequenceEqual(Utf8.GetBytes(device)) ||
                !CryptographicOperations.FixedTimeEquals(fields.AsSpan(deviceLength, tokenLength), expectedSecret))
                throw new UnauthorizedAccessException("文件传输授权与此电脑不符。");
            return (fields.AsSpan(deviceLength + tokenLength, nameLength).ToArray(), lengths[3]);
        }
        finally
        {
            CryptographicOperations.ZeroMemory(fields);
            CryptographicOperations.ZeroMemory(expectedSecret);
        }
    }

    private static async Task CopyExactlyAsync(Stream source, Stream destination, long length, CancellationTokenSource idle,
        Action<long>? progress = null)
    {
        var token = idle.Token;
        var buffer = new byte[65536];
        long remaining = length;
        while (remaining > 0)
        {
            idle.CancelAfter(IdleTimeout);
            var count = await source.ReadAsync(buffer.AsMemory(0, (int)Math.Min(buffer.Length, remaining)), token).ConfigureAwait(false);
            if (count == 0) throw new EndOfStreamException("文件传输中断。");
            await destination.WriteAsync(buffer.AsMemory(0, count), token).ConfigureAwait(false);
            remaining -= count;
            progress?.Invoke(remaining);
        }
    }
}
