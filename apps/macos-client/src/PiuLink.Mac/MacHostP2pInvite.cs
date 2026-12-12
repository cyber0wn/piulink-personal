using System.Diagnostics;
using System.Net;
using System.Net.Http.Headers;
using System.Net.Http.Json;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Text.Json;
using PiuLink.Rendezvous;

namespace PiuLink.Mac;

internal static class MacHostP2pInvite
{
    private const int MaxTunnels = 4;
    private static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web);
    private sealed record DirectoryJob(string Ticket, PunchOffer Offer);
    private sealed record PunchOffer(string Id, long Time, string Wrapped, string Cert, string Signature);
    private sealed record SidecarEvent(string? Type, int? FileTransferPort);

    private static int[] ExternalTcpPorts(bool files)
    {
        const int basePort = MacHostPortConfig.DefaultHttpPort;
        int[] ports =
        [
            MacHostPortConfig.Https(basePort), basePort, MacHostPortConfig.Rtsp(basePort),
            MacHostPortConfig.CompanionPort
        ];
        return files ? [.. ports, MacHostPortConfig.FileTransferPort] : ports;
    }

    internal static async Task RunAsync(MacHostRuntime host, Guid invitationId, string owner, HostInvite invite,
        Action<bool> readiness, CancellationToken token)
    {
        var profile = Path.Combine(DesktopPlatform.Config, "Host");
        using var identity = X509Certificate2.CreateFromPemFile(Path.Combine(profile, "host.pem"), Path.Combine(profile, "host-key.pem"));
        using var http = new HttpClient(new HttpClientHandler { AllowAutoRedirect = false })
        {
            Timeout = TimeSpan.FromSeconds(6), MaxResponseContentBufferSize = 4096
        };
        var sidecar = Path.Combine(AppContext.BaseDirectory, "piulink-direct");
        if (!File.Exists(sidecar)) throw new IOException("找不到 P2P 传输组件。");
        await RegisterAsync(http, owner, invite, identity, sidecar, readiness, token, host, invitationId).ConfigureAwait(false);
    }

    internal static async Task RegisterAsync(HttpClient http, string owner, HostInvite invite, X509Certificate2 identity,
        string sidecar, Action<bool> readiness, CancellationToken token, MacHostRuntime? runtime = null,
        Guid invitationId = default)
    {
        if (owner.Length != 64 || owner.Any(character => !char.IsAsciiHexDigitLower(character)) ||
            HostInvite.FromOwner(owner, invite.HostId, invite.ServiceBase).Room != invite.Room ||
            HostInvite.NormalizeService(invite.ServiceBase) != invite.ServiceBase)
            throw new InvalidDataException("邀请目录凭据无效。");
        using (var publicKey = identity.GetRSAPublicKey())
        {
            if (publicKey is null || !identity.HasPrivateKey ||
                Convert.ToHexString(SHA256.HashData(publicKey.ExportSubjectPublicKeyInfo())) != invite.HostKey)
                throw new CryptographicException("邀请标识与本机串流证书不符。");
        }

        using var lifetime = CancellationTokenSource.CreateLinkedTokenSource(token);
        var running = new List<ActiveOffer>();
        var seen = new Dictionary<string, long>(StringComparer.OrdinalIgnoreCase);
        var certificate = Convert.ToBase64String(identity.RawData);
        var publishAfter = DateTimeOffset.MinValue;
        bool ready = false;
        void SetReady(bool next)
        {
            if (ready == next) return;
            ready = next;
            readiness(next);
        }

        try
        {
            while (!token.IsCancellationRequested)
            {
                for (int i = running.Count - 1; i >= 0; i--)
                {
                    if (running[i].Task.IsCompleted)
                    {
                        running[i].Cancel.Dispose();
                        running.RemoveAt(i);
                    }
                }
                bool waited = false;
                try
                {
                    if (DateTimeOffset.UtcNow >= publishAfter)
                    {
                        using var publish = Request(invite, owner, "v1/publish", new { hostId = invite.HostId, addresses = Array.Empty<string>() });
                        using var reply = await http.SendAsync(publish, token).ConfigureAwait(false);
                        reply.EnsureSuccessStatusCode();
                        publishAfter = DateTimeOffset.UtcNow.AddSeconds(30);
                    }

                    using var poll = Request(invite, owner, "v2/host", new { hostId = invite.HostId, cert = certificate });
                    bool roomAvailable = running.Count < MaxTunnels;
                    if (roomAvailable) poll.Headers.TryAddWithoutValidation("Prefer", "wait=2");
                    else poll.Headers.TryAddWithoutValidation("X-PiuLink-Host-Busy", "1");
                    poll.Headers.TryAddWithoutValidation("X-PiuLink-Public-Direct", "enabled");
                    using var response = await http.SendAsync(poll, token).ConfigureAwait(false);
                    response.EnsureSuccessStatusCode();
                    waited = roomAvailable && response.Headers.TryGetValues("Preference-Applied", out var values) && values.Contains("wait=2");
                    SetReady(response.StatusCode is HttpStatusCode.OK or HttpStatusCode.NoContent);
                    if (roomAvailable && response.StatusCode == HttpStatusCode.OK)
                    {
                        var job = await response.Content.ReadFromJsonAsync<DirectoryJob>(Json, token).ConfigureAwait(false);
                        long now = DateTimeOffset.UtcNow.ToUnixTimeSeconds();
                        foreach (var expired in seen.Where(pair => pair.Value < now - 120).Select(pair => pair.Key).ToArray())
                            seen.Remove(expired);
                        if (job is { Ticket.Length: > 0 and <= 512, Offer.Id.Length: 32 } &&
                            job.Offer.Id.All(char.IsAsciiHexDigit) && job.Offer.Time >= now - 65 && job.Offer.Time <= now + 45 &&
                            seen.Count < 256 && seen.TryAdd(job.Offer.Id, now))
                        {
                            var offerFingerprint = TryOfferFingerprint(job.Offer.Cert);
                            if (offerFingerprint is not null)
                            {
                                foreach (var existing in running)
                                {
                                    if (string.Equals(existing.Fingerprint, offerFingerprint, StringComparison.OrdinalIgnoreCase)
                                        && running.Count >= MaxTunnels - 1)
                                    {
                                        existing.Cancel.Cancel();
                                    }
                                }
                            }
                            var slot = new ActiveOffer(offerFingerprint, lifetime.Token);
                            slot.Task = RunOfferAsync(job, invite, identity, sidecar, runtime, invitationId, slot.Cancel.Token);
                            running.Add(slot);
                        }
                    }
                }
                catch (Exception error) when (!token.IsCancellationRequested && error is HttpRequestException or OperationCanceledException or JsonException)
                {
                    SetReady(false);
                    await Task.Delay(TimeSpan.FromSeconds(2), token).ConfigureAwait(false);
                    continue;
                }
                if (!waited) await Task.Delay(TimeSpan.FromSeconds(1), token).ConfigureAwait(false);
            }
        }
        catch (OperationCanceledException) when (token.IsCancellationRequested) { }
        finally
        {
            lifetime.Cancel();
            SetReady(false);
            await Task.WhenAll(running.Select(slot => slot.Task)).ConfigureAwait(false);
            foreach (var slot in running) slot.Cancel.Dispose();
        }
    }

    private sealed class ActiveOffer(string? fingerprint, CancellationToken parent)
    {
        public string? Fingerprint { get; } = fingerprint;
        public CancellationTokenSource Cancel { get; } = CancellationTokenSource.CreateLinkedTokenSource(parent);
        public Task Task { get; set; } = Task.CompletedTask;
    }

    private static string? TryOfferFingerprint(string? certBase64)
    {
        if (certBase64 is not { Length: > 0 and <= 3000 }) return null;
        try
        {
            using var cert = new X509Certificate2(Convert.FromBase64String(certBase64));
            return Convert.ToHexString(SHA256.HashData(cert.RawData)).ToLowerInvariant();
        }
        catch
        {
            return null;
        }
    }

    private static HttpRequestMessage Request(HostInvite invite, string owner, string resource, object body)
    {
        var request = new HttpRequestMessage(HttpMethod.Post, invite.ServiceBase + resource)
        {
            Content = JsonContent.Create(body)
        };
        request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", owner);
        return request;
    }

    private static async Task RunOfferAsync(DirectoryJob job, HostInvite invite, X509Certificate2 host, string sidecar,
        MacHostRuntime? runtime, Guid invitationId, CancellationToken token)
    {
        var routeId = Guid.NewGuid();
        string? fingerprint = null;
        try
        {
            var offer = job.Offer;
            if (offer.Cert is not { Length: > 0 and <= 3000 } || offer.Signature is not { Length: > 0 and <= 1024 } ||
                offer.Wrapped is not { Length: > 0 and <= 1024 }) return;
            using var device = new X509Certificate2(Convert.FromBase64String(offer.Cert));
            using var deviceKey = device.GetRSAPublicKey();
            using var hostKey = host.GetRSAPrivateKey();
            if (deviceKey is null || hostKey is null || deviceKey.KeySize < 2048) return;
            var transcript = Encoding.ASCII.GetBytes($"piulink-punch-v2\n{invite.Room}\n{offer.Id}\n{offer.Time}\n{offer.Wrapped}");
            if (!deviceKey.VerifyData(transcript, Convert.FromBase64String(offer.Signature), HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1))
                return;
            byte[] secret = hostKey.Decrypt(Convert.FromBase64String(offer.Wrapped), RSAEncryptionPadding.OaepSHA256);
            int? ingress = null;
            string config;
            try
            {
                if (secret.Length != 32) return;
                if (runtime is not null && invitationId != Guid.Empty)
                {
                    fingerprint = device.GetCertHashString(HashAlgorithmName.SHA256).ToLowerInvariant();
                    try
                    {
                        ingress = await runtime.OpenFileTunnelAsync(invitationId, fingerprint, routeId, token)
                            .ConfigureAwait(false);
                    }
                    catch (Exception error) when (!token.IsCancellationRequested && IsRouteFailure(error))
                    {
                        await LocalLog.WriteAsync("P2P file ingress is unavailable.").ConfigureAwait(false);
                    }
                }
                var settings = new Dictionary<string, object>
                {
                    ["role"] = "host",
                    ["clientId"] = "host",
                    ["privateCompanion"] = true,
                    ["tcpPorts"] = ExternalTcpPorts(ingress.HasValue),
                    ["lease"] = new
                    {
                        serviceBase = invite.ServiceBase, leaseId = offer.Id, ticket = job.Ticket,
                        transportKey = Convert.ToBase64String(secret).TrimEnd('=').Replace('+', '-').Replace('/', '_'),
                        sourceClientId = "source", hostClientId = "host"
                    }
                };
                if (ingress is { } inboundPort)
                {
                    settings["privateFileTransferPort"] = inboundPort;
                    settings["reverseFileTransfer"] = true;
                }
                config = JsonSerializer.Serialize(settings);
            }
            finally { CryptographicOperations.ZeroMemory(secret); }

            token.ThrowIfCancellationRequested();
            using var process = Process.Start(new ProcessStartInfo(sidecar)
            {
                RedirectStandardInput = true,
                RedirectStandardOutput = true,
                UseShellExecute = false,
                CreateNoWindow = true
            }) ?? throw new IOException("无法启动 P2P 传输组件。");
            try
            {
                await process.StandardInput.WriteLineAsync(config.AsMemory(), token).ConfigureAwait(false);
                await process.StandardInput.FlushAsync(token).ConfigureAwait(false);
                if (runtime is not null && fingerprint is not null && ingress is { } privatePort)
                    await TrackFileRouteAsync(process.StandardOutput, runtime, invitationId, fingerprint, routeId,
                        privatePort, token).ConfigureAwait(false);
                else
                    await process.StandardOutput.BaseStream.CopyToAsync(Stream.Null, token).ConfigureAwait(false);
            }
            finally
            {
                process.StandardInput.Close();
                using var shutdown = new CancellationTokenSource(TimeSpan.FromSeconds(2));
                try { await process.WaitForExitAsync(shutdown.Token).ConfigureAwait(false); }
                catch (OperationCanceledException)
                {
                    try { process.Kill(); }
                    catch (InvalidOperationException) when (process.HasExited) { }
                    await process.WaitForExitAsync().ConfigureAwait(false);
                }
            }
        }
        catch (OperationCanceledException) when (token.IsCancellationRequested) { }
        catch (Exception error) when (error is CryptographicException or FormatException or IOException or System.ComponentModel.Win32Exception)
        {
            await LocalLog.WriteAsync($"P2P transport setup failed: {error.GetType().Name}").ConfigureAwait(false);
        }
        finally
        {
            // An open request may have reached Rust before its response was cancelled.
            if (runtime is not null && fingerprint is not null)
            {
                using var cleanup = new CancellationTokenSource(TimeSpan.FromSeconds(3));
                try { await runtime.RemoveFileTunnelAsync(invitationId, fingerprint, routeId, cleanup.Token).ConfigureAwait(false); }
                catch (Exception error) when (IsRouteFailure(error)) { }
            }
        }
    }

    private static async Task TrackFileRouteAsync(StreamReader output, MacHostRuntime runtime, Guid invitationId,
        string fingerprint, Guid routeId, int privatePort, CancellationToken token)
    {
        while (await output.ReadLineAsync(token).ConfigureAwait(false) is { } line)
        {
            if (line.Length is 0 or > 4096) continue;
            SidecarEvent? message;
            try { message = JsonSerializer.Deserialize<SidecarEvent>(line, Json); }
            catch (JsonException) { continue; }
            if (message?.Type != "ready") continue;
            if (message.FileTransferPort is { } port && port is >= 1024 and <= 65535 && port != privatePort)
            {
                try
                {
                    await runtime.RegisterFileTunnelAsync(invitationId, fingerprint, routeId, port, token).ConfigureAwait(false);
                }
                catch (Exception error) when (!token.IsCancellationRequested && IsRouteFailure(error))
                {
                    await LocalLog.WriteAsync("P2P reverse file route is unavailable.").ConfigureAwait(false);
                }
            }
            // Subsequent sidecar lines cannot replace the port negotiated at readiness.
            break;
        }
        await output.BaseStream.CopyToAsync(Stream.Null, token).ConfigureAwait(false);
    }

    private static bool IsRouteFailure(Exception error) =>
        error is IOException or InvalidOperationException or OperationCanceledException or TimeoutException;
}
