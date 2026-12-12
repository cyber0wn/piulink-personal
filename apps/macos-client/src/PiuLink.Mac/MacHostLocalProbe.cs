using System.Globalization;
using System.Net;
using System.Net.Sockets;
using System.Xml;
using System.Xml.Linq;

namespace PiuLink.Mac;

internal enum MacHostLocalConnection
{
    Ready,
    NotRunning,
    Refused,
    TimedOut,
    InvalidResponse,
    WrongIdentity,
    Unreachable,
    HostChanged,
    StatusUnavailable
}

internal sealed record MacHostLocalDiagnostics(MacHostLocalConnection Connection, bool IsAvailable, bool IsRunning,
    bool? AdminReady = null, int? ActiveDisplays = null, bool? FileTransferReady = null, bool? InputAllowed = null,
    bool? Hevc = null, bool? Discovery = null, bool? CompanionReady = null, bool? DeviceAccess = null,
    bool? ScreenCaptureAllowed = null);

internal static class MacHostLocalProbe
{
    private const int MaximumBody = 16 * 1024;
    private static readonly HttpClient Http = new(new SocketsHttpHandler
    {
        AllowAutoRedirect = false,
        UseProxy = false,
        MaxResponseHeadersLength = 8
    }) { Timeout = Timeout.InfiniteTimeSpan };

    internal static Task<MacHostLocalConnection> CheckAsync(int port, Guid? expectedHost,
        CancellationToken token, TimeSpan? timeout = null) =>
        CheckAsync("127.0.0.1", port, expectedHost, token, timeout);

    internal static async Task<MacHostLocalConnection> CheckAsync(string host, int port, Guid? expectedHost,
        CancellationToken token, TimeSpan? timeout = null)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(timeout ?? TimeSpan.FromSeconds(3));
        using var request = new HttpRequestMessage(HttpMethod.Get, new UriBuilder("http", host, port, "/serverinfo").Uri);
        request.Headers.ConnectionClose = true;
        try
        {
            using var response = await Http.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, deadline.Token)
                .ConfigureAwait(false);
            if (response.StatusCode != HttpStatusCode.OK || response.Content.Headers.ContentLength > MaximumBody)
                return MacHostLocalConnection.InvalidResponse;
            await using var input = await response.Content.ReadAsStreamAsync(deadline.Token).ConfigureAwait(false);
            var bytes = new byte[MaximumBody + 1];
            int total = 0;
            while (total < bytes.Length)
            {
                int count = await input.ReadAsync(bytes.AsMemory(total), deadline.Token).ConfigureAwait(false);
                if (count == 0) break;
                total += count;
            }
            if (total > MaximumBody) return MacHostLocalConnection.InvalidResponse;
            using var body = new MemoryStream(bytes, 0, total, writable: false);
            using var reader = XmlReader.Create(body, new XmlReaderSettings
            {
                DtdProcessing = DtdProcessing.Prohibit,
                XmlResolver = null,
                MaxCharactersInDocument = MaximumBody
            });
            var root = XDocument.Load(reader).Root;
            if (root?.Name != "root" || (string?)root.Attribute("status_code") != "200" ||
                !TrySingleValue(root, "uniqueid", out var advertised) || advertised.Length is not (32 or 36) ||
                !Guid.TryParseExact(advertised, advertised.Length == 32 ? "N" : "D", out var responseId) || responseId == Guid.Empty ||
                !TrySingleValue(root, "currentgame", out var application) ||
                !int.TryParse(application, NumberStyles.None, CultureInfo.InvariantCulture, out _))
                return MacHostLocalConnection.InvalidResponse;
            if (expectedHost is null || expectedHost == Guid.Empty) return MacHostLocalConnection.StatusUnavailable;
            return responseId == expectedHost ? MacHostLocalConnection.Ready : MacHostLocalConnection.WrongIdentity;
        }
        catch (OperationCanceledException) when (!token.IsCancellationRequested) { return MacHostLocalConnection.TimedOut; }
        catch (HttpRequestException error) when (error.InnerException is SocketException { SocketErrorCode: SocketError.ConnectionRefused })
        { return MacHostLocalConnection.Refused; }
        catch (HttpRequestException error) when (error.InnerException is SocketException { SocketErrorCode: SocketError.TimedOut })
        { return MacHostLocalConnection.TimedOut; }
        catch (HttpRequestException error) when (error.HttpRequestError is HttpRequestError.InvalidResponse or
            HttpRequestError.ConfigurationLimitExceeded or HttpRequestError.ResponseEnded)
        { return MacHostLocalConnection.InvalidResponse; }
        catch (HttpIOException error) when (error.HttpRequestError is HttpRequestError.InvalidResponse or
            HttpRequestError.ConfigurationLimitExceeded or HttpRequestError.ResponseEnded)
        { return MacHostLocalConnection.InvalidResponse; }
        catch (XmlException) { return MacHostLocalConnection.InvalidResponse; }
        catch (Exception error) when (error is HttpRequestException or IOException)
        { return MacHostLocalConnection.Unreachable; }
    }

    private static bool TrySingleValue(XElement root, XName name, out string value)
    {
        using var elements = root.Elements(name).GetEnumerator();
        if (elements.MoveNext())
        {
            var field = elements.Current;
            if (!field.HasElements && !elements.MoveNext())
            {
                value = field.Value;
                return true;
            }
        }
        value = string.Empty;
        return false;
    }
}
