using System.Text.Json.Serialization;

namespace PiuLink.Host.Services;

public sealed record FileTransferPairRequest(string DeviceId, string DeviceName, string? Token, string RemoteAddress,
    bool RefreshOnly, string CertificateFingerprint, int? ReceiverPort = null, bool DirectoryV1 = false)
{
    internal static bool ValidReceiverPort(int? port) => port is null or 48012 or 48013;
}

public sealed record FileTransferPairResponse(string Status, string Token, int Port, string Transport = "tls-v2",
    int? ReceiverPort = null, [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingDefault)] bool DirectoryV1 = false);
