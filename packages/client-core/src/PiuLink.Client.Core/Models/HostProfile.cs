namespace PiuLink.Client.Core.Models;

public sealed record HostPhysicalModePreference(string OutputKey, int Width, int Height, int RefreshRate);

public sealed record HostConnectionRoute(Guid Id, string Label, string Address, bool UseP2p = false);
public sealed record HostConnectionHistory(DateTimeOffset ConnectedAt, string Address, Guid? RouteId = null);

public sealed record HostProfile(
    Guid Id,
    string Name,
    string Address,
    DateTimeOffset CreatedAt,
    DateTimeOffset? LastConnectedAt = null,
    StreamProfile? StreamSettings = null,
    string? DisplayId = null,
    string[]? RecentApplications = null,
    string? MacAddress = null,
    string? InviteLink = null,
    string? AccessHostKey = null,
    bool AppAuthorizationRequired = false,
    HostPhysicalModePreference? PhysicalMode = null,
    string? Remark = null,
    HostConnectionRoute[]? ConnectionRoutes = null,
    Guid? PreferredRouteId = null,
    HostConnectionHistory[]? ConnectionHistory = null,
    string[]? FavoriteApplications = null)
{
    [System.Text.Json.Serialization.JsonIgnore(Condition = System.Text.Json.Serialization.JsonIgnoreCondition.WhenWritingNull)]
    public Guid? PairedHostId { get; init; }

    [System.Text.Json.Serialization.JsonIgnore]
    public string DisplayName => string.IsNullOrWhiteSpace(Remark) ? Name : Remark;
}

public sealed record HostProbeResult(
    bool IsReachable,
    TimeSpan? Latency,
    string Detail)
{
    public static HostProbeResult Reachable(TimeSpan latency) =>
        new(true, latency, $"Sunshine control port responded in {Math.Max(1, latency.TotalMilliseconds):0} ms.");

    public Exception? Error { get; init; }

    public static HostProbeResult Unreachable(string detail, Exception? error = null) =>
        new(false, null, detail) { Error = error };
}
