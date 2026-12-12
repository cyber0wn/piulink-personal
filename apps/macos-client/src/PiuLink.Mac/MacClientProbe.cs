using System.Text.Json;
using PiuLink.Client.Core.Networking;
using PiuLink.Client.Core.Streaming;

namespace PiuLink.Mac;

internal static class MacClientProbe
{
    private static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web);

    internal static async Task<int> RunAsync(string[] args, TextWriter output)
    {
        GameStreamHostProbeResult Result(string error, HostEndpoint? endpoint = null) =>
            new(false, endpoint?.Host, endpoint?.MoonlightTarget, null, null, [], error);
        if (args is not ["--probe-host", var address])
        {
            await output.WriteLineAsync(JsonSerializer.Serialize(Result("invalid_arguments"), Json)).ConfigureAwait(false);
            return 2;
        }
        HostEndpoint endpoint;
        try { endpoint = HostEndpoint.Parse(address); }
        catch (FormatException)
        {
            await output.WriteLineAsync(JsonSerializer.Serialize(Result("invalid_address"), Json)).ConfigureAwait(false);
            return 2;
        }

        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(22));
        GameStreamHostProbeResult result;
        try
        {
            result = await GameStreamHostProbe.ReadAsync(endpoint, deadline.Token).ConfigureAwait(false);
            if (!MacConnectionCli.HasExplicitPort(address) && endpoint.Port == MacHostPortConfig.DefaultHttpPort &&
                result.Error is "unreachable" or "invalid_host")
            {
                endpoint = endpoint with { Port = MacHostPortConfig.LegacyHttpPort };
                result = await GameStreamHostProbe.ReadAsync(endpoint, deadline.Token).ConfigureAwait(false);
            }
        }
        catch (OperationCanceledException) { result = Result("timeout", endpoint); }
        catch (Exception) { result = Result("probe_failed", endpoint); }
        await output.WriteLineAsync(JsonSerializer.Serialize(result, Json)).ConfigureAwait(false);
        return result.Ok ? 0 : 1;
    }
}
