using System.Net;
using System.Security.Authentication;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Xml;
using PiuLink.Client.Core.Networking;

namespace PiuLink.Client.Core.Streaming;

public sealed record GameStreamHostProbeResult(bool Ok, string? Host, string? Address, bool? Paired,
    string? DeviceAccess, IReadOnlyList<string> Apps, string? Error);

/// <summary>Reads an already configured Unix Qt identity without creating or enrolling one.</summary>
public static class GameStreamHostProbe
{
    public static Task<GameStreamHostProbeResult> ReadAsync(HostEndpoint endpoint, CancellationToken token) =>
        ReadAsync(endpoint, hostId => UnixQtIdentity.ReadStored(hostId), token);

    internal static async Task<GameStreamHostProbeResult> ReadAsync(HostEndpoint endpoint,
        Func<string, (X509Certificate2? Certificate, byte[]? Pin)> readIdentity, CancellationToken token)
    {
        string host = endpoint.Host;
        string? access = null;
        GameStreamHostProbeResult Failure(string code, bool? paired = null) =>
            new(false, host, endpoint.MoonlightTarget, paired, access, [], code);
        (string Id, bool DeviceAccess, int? HttpsPort, int CompanionPort) advertisement;
        try
        {
            advertisement = await QtCompanionIdentity.ReadIdentityAdvertisementAsync(endpoint, token).ConfigureAwait(false);
            access = advertisement.DeviceAccess ? "required" : "not_required";
        }
        catch (Exception error) when (!token.IsCancellationRequested && error is HttpRequestException or TimeoutException)
        {
            return Failure("unreachable");
        }
        catch (Exception error) when (error is IOException or XmlException)
        {
            return Failure("invalid_host");
        }

        X509Certificate2? certificate;
        byte[]? pin;
        try { (certificate, pin) = readIdentity(advertisement.Id); }
        catch (Exception error) when (error is IOException or XmlException or FormatException or CryptographicException)
        {
            return Failure("identity_unavailable");
        }
        using (certificate)
        {
            if (certificate is null || pin is null) return Failure("not_paired", false);
            using var control = new GameStreamSessionControl(endpoint, advertisement.Id, advertisement.HttpsPort,
                new HttpClient(QtCompanionIdentity.CreateHandler(certificate, pin)) { Timeout = TimeSpan.FromSeconds(10) });
            try
            {
                var info = await control.ReadServerInfoAsync(token).ConfigureAwait(false);
                if (!string.Equals(info.Element("uniqueid")?.Value, advertisement.Id, StringComparison.OrdinalIgnoreCase))
                    return Failure("host_identity_changed");
                bool accessRequired = info.Element("PiuLinkDeviceAccess")?.Value switch
                {
                    "1" => true,
                    "0" => false,
                    _ => advertisement.DeviceAccess
                };
                if (info.Element("hostname")?.Value.Trim() is { Length: > 0 and <= 120 } name && !name.Any(char.IsControl))
                    host = name;
                access = accessRequired ? "required" : "not_required";
                if (info.Element("PairStatus")?.Value != "1") return Failure("not_paired", false);
                if (accessRequired) access = "enrolled";
            }
            catch (HttpRequestException error) when (error.StatusCode is HttpStatusCode.Unauthorized or HttpStatusCode.Forbidden)
            {
                return Failure("not_paired", false);
            }
            catch (Exception error) when (error is AuthenticationException or CryptographicException ||
                error is HttpRequestException { HttpRequestError: HttpRequestError.SecureConnectionError })
            {
                return Failure("authentication_failed");
            }
            catch (Exception error) when (!token.IsCancellationRequested && error is HttpRequestException or OperationCanceledException)
            {
                return Failure("unreachable");
            }
            catch (Exception error) when (error is IOException or XmlException)
            {
                return Failure("invalid_host");
            }
            try
            {
                var apps = await control.ListAppsAsync(token).ConfigureAwait(false);
                return new(true, host, endpoint.MoonlightTarget, true, access, apps, null);
            }
            catch (Exception error) when (!token.IsCancellationRequested && error is IOException or HttpRequestException or
                XmlException or OperationCanceledException or FormatException)
            {
                return Failure("apps_unavailable", true);
            }
        }
    }
}
