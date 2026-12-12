using System.Net.Sockets;
using System.Xml;
using System.Xml.Linq;

namespace PiuLink.Host.Core.Diagnostics;

public enum LocalStreamingResponse
{
    Ready,
    NoListener,
    TimedOut,
    UnexpectedResponse,
    Unreachable
}

public static class LocalStreamingProbe
{
    public static int Port => RustHostPortConfig.HttpPort;
    private static Uri ServerInfo => new($"http://127.0.0.1:{Port}/serverinfo");
    private static readonly HttpClient Http = new(new SocketsHttpHandler { AllowAutoRedirect = false, UseProxy = false })
    {
        Timeout = TimeSpan.FromSeconds(3),
        MaxResponseContentBufferSize = 16 * 1024
    };

    public static async Task<LocalStreamingResponse> CheckAsync()
    {
        try
        {
            using var response = await Http.GetAsync(ServerInfo).ConfigureAwait(false);
            using var stream = await response.Content.ReadAsStreamAsync().ConfigureAwait(false);
            return response.IsSuccessStatusCode && IsServerInfo(stream)
                ? LocalStreamingResponse.Ready : LocalStreamingResponse.UnexpectedResponse;
        }
        catch (OperationCanceledException) { return LocalStreamingResponse.TimedOut; }
        catch (HttpRequestException error) when (error.InnerException is SocketException { SocketErrorCode: SocketError.ConnectionRefused })
        {
            return LocalStreamingResponse.NoListener;
        }
        catch (HttpRequestException error) when (error.HttpRequestError is HttpRequestError.ConfigurationLimitExceeded
            or HttpRequestError.InvalidResponse)
        {
            return LocalStreamingResponse.UnexpectedResponse;
        }
        catch (HttpRequestException) { return LocalStreamingResponse.Unreachable; }
        catch (IOException) { return LocalStreamingResponse.Unreachable; }
    }

    public static bool IsServerInfo(Stream input)
    {
        try
        {
            using var reader = XmlReader.Create(input, new XmlReaderSettings
            {
                DtdProcessing = DtdProcessing.Prohibit,
                MaxCharactersInDocument = 16 * 1024
            });
            var root = XDocument.Load(reader, LoadOptions.None).Root;
            return root?.Name == "root" && (string?)root.Attribute("status_code") == "200" &&
                !string.IsNullOrWhiteSpace((string?)root.Element("uniqueid")) &&
                int.TryParse((string?)root.Element("currentgame"), out var gameId) && gameId >= 0;
        }
        catch (XmlException) { return false; }
    }
}
