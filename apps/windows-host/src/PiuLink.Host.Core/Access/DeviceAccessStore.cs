using System.Text.Json;
using PiuLink.Rendezvous;

namespace PiuLink.Host.Core.Access;

internal sealed record PasswordVerifier(byte[] Salt, byte[] Hash);

internal sealed record DeviceAccessState(string HostKey, [property: System.Text.Json.Serialization.JsonRequired] PasswordVerifier? Password,
    ConnectedDevice[] Devices, bool PublicEnabled = false, byte[]? PublicRecoveryHash = null);

/// <summary>The caller places the state under the host owner's private configuration directory.</summary>
internal sealed class DeviceAccessStore(string path)
{
    private readonly string _path = Path.GetFullPath(path);

    public DeviceAccessState Load(string hostKey)
    {
        FileStream input;
        try { input = File.OpenRead(_path); }
        catch (FileNotFoundException) { return new(hostKey, null, []); }
        catch (DirectoryNotFoundException) { return new(hostKey, null, []); }
        using (input)
        {
            if (input.Length > 128 * 1024) throw new InvalidDataException("Device access state is too large.");
            var state = JsonSerializer.Deserialize<DeviceAccessState>(input);
            if (state?.HostKey != hostKey || (state.Password is not null && state.Password is not { Salt.Length: 16, Hash.Length: 32 }) ||
                state.PublicRecoveryHash is { Length: not 32 } ||
                state.Devices is not { Length: <= 128 } ||
                state.Devices.Any(device => device is null || !DeviceProof.IsFingerprint(device.KeyFingerprint) ||
                    !DeviceProof.IsFingerprint(device.StreamCertificate) || device.Name is not { Length: > 0 and <= 80 }) ||
                state.Devices.Select(device => device.KeyFingerprint).Distinct().Count() != state.Devices.Length ||
                state.Devices.Select(device => device.StreamCertificate).Distinct().Count() != state.Devices.Length)
                throw new InvalidDataException("Device access state does not match this host.");
            return state;
        }
    }

    public void Save(DeviceAccessState state)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(_path)!);
        var temporary = $"{_path}.{Guid.NewGuid():N}.tmp";
        try
        {
            using (var output = new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                JsonSerializer.Serialize(output, state);
                output.Flush(flushToDisk: true);
            }
            File.Move(temporary, _path, overwrite: true);
        }
        finally { File.Delete(temporary); }
    }
}
