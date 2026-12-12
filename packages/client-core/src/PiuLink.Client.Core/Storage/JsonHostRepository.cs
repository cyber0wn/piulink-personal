using System.Text.Json;
using PiuLink.Client.Core.Models;
using PiuLink.Client.Core.Networking;

namespace PiuLink.Client.Core.Storage;

public sealed class JsonHostRepository
{
    private static readonly JsonSerializerOptions SerializerOptions = new()
    {
        WriteIndented = true,
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase
    };

    public JsonHostRepository(string? filePath = null)
    {
        FilePath = filePath ?? Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "ATIPiu Labs",
            "PiuLink Client",
            "hosts.json");
    }

    public string FilePath { get; }

    public async Task<IReadOnlyList<HostProfile>> LoadAsync(CancellationToken cancellationToken = default)
    {
        FileStream snapshot;
        try
        {
            // Readers can finish an existing snapshot while another process replaces the file.
            snapshot = new FileStream(FilePath, FileMode.Open, FileAccess.Read, FileShare.Read | FileShare.Delete);
        }
        catch (FileNotFoundException) { return []; }
        catch (DirectoryNotFoundException) { return []; }

        await using var stream = snapshot;
        var hosts = await JsonSerializer.DeserializeAsync<List<HostProfile>>(
            stream,
            SerializerOptions,
            cancellationToken).ConfigureAwait(false);

        if (hosts is null) throw new InvalidDataException("The saved host list is null.");
        Validate(hosts);
        // Pre-migration profiles omitted the then-default port. Pin those
        // addresses to the legacy port before passing them to any caller.
        return hosts.Select(host => host with {
            Address = HostEndpoint.ParseLegacySavedAddress(host.Address).MoonlightTarget
        }).ToArray();
    }

    private static void Validate(IEnumerable<HostProfile> hosts)
    {
        var ids = new HashSet<Guid>();
        foreach (var host in hosts)
        {
            if (host is null || host.Id == Guid.Empty || string.IsNullOrWhiteSpace(host.Name) || !ids.Add(host.Id))
                throw new InvalidDataException("The saved host list contains an invalid record.");
            HostEndpoint.Parse(host.Address);
            host.StreamSettings?.Validate();
        }
    }

    public async Task SaveAsync(
        IReadOnlyCollection<HostProfile> hosts,
        CancellationToken cancellationToken = default)
    {
        await using var writer = await AcquireWriterAsync(cancellationToken).ConfigureAwait(false);
        await WriteAsync(hosts, cancellationToken).ConfigureAwait(false);
    }

    public async Task MutateAsync(Func<IReadOnlyList<HostProfile>, IReadOnlyCollection<HostProfile>> mutate,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(mutate);
        await using var writer = await AcquireWriterAsync(cancellationToken).ConfigureAwait(false);
        var previous = await LoadAsync(cancellationToken).ConfigureAwait(false);
        await WriteAsync(mutate(previous), cancellationToken).ConfigureAwait(false);
    }

    private async Task<FileStream> AcquireWriterAsync(CancellationToken token)
    {
        var directory = Path.GetDirectoryName(FilePath)
            ?? throw new InvalidOperationException("Host repository path has no parent directory.");
        Directory.CreateDirectory(directory);
        for (var attempt = 0; ; attempt++)
        {
            token.ThrowIfCancellationRequested();
            try { return new FileStream(FilePath + ".lock", FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.None); }
            catch (IOException error) when (attempt < 60 && IsWriterBusy(error))
            {
                await Task.Delay(50, token).ConfigureAwait(false);
            }
        }
    }

    private static bool IsWriterBusy(IOException error)
    {
        int code = error.HResult & 0xffff;
        // FileStream reports EWOULDBLOCK when the Unix lock cannot be acquired.
        return OperatingSystem.IsWindows() ? code is 32 or 33 : code == (OperatingSystem.IsMacOS() ? 35 : 11);
    }

    private async Task WriteAsync(IReadOnlyCollection<HostProfile> hosts, CancellationToken cancellationToken)
    {
        Validate(hosts);
        var persisted = hosts.Select(host => host with {
            Address = HostEndpoint.Parse(host.Address).MoonlightTarget
        }).ToArray();
        var directory = Path.GetDirectoryName(FilePath)
            ?? throw new InvalidOperationException("Host repository path has no parent directory.");
        Directory.CreateDirectory(directory);

        var temporaryPath = Path.Combine(directory, $"hosts-{Guid.NewGuid():N}.tmp");
        var options = new FileStreamOptions
        {
            Mode = FileMode.CreateNew,
            Access = FileAccess.Write,
            Share = FileShare.None,
            Options = FileOptions.Asynchronous | FileOptions.WriteThrough
        };
        // The profile may contain invitation secrets. Restrict the file before writing any bytes.
        if (!OperatingSystem.IsWindows())
            options.UnixCreateMode = UnixFileMode.UserRead | UnixFileMode.UserWrite;
        try
        {
            await using (var stream = new FileStream(temporaryPath, options))
            {
                await JsonSerializer.SerializeAsync(
                    stream,
                    persisted,
                    SerializerOptions,
                    cancellationToken).ConfigureAwait(false);
                await stream.FlushAsync(cancellationToken).ConfigureAwait(false);
            }

            cancellationToken.ThrowIfCancellationRequested();
            File.Move(temporaryPath, FilePath, true);
        }
        finally
        {
            if (File.Exists(temporaryPath))
            {
                File.Delete(temporaryPath);
            }
        }
    }
}
