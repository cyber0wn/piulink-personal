using System.Diagnostics;
using System.IO;
using System.Net;
using System.Net.Http;
using System.Net.Http.Json;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Text.Json;
using PiuLink.Rendezvous;

namespace PiuLink.Host.Services;

internal static class DirectInviteHost
{
    private sealed record Offer(string Id, long Time, string Cert, string Wrapped, string Signature);
    private sealed record Pending(Offer Offer, string Ticket);
    private sealed record SidecarEvent(string Type, string? Reason, int FileTransferPort);
    private static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web);

    private sealed class ActivePunch
    {
        public string? Fingerprint { get; }
        public CancellationTokenSource Cancel { get; }
        public bool Ready { get; set; }
        public Task Task { get; set; } = Task.CompletedTask;

        public ActivePunch(string? fingerprint, CancellationToken parent)
        {
            Fingerprint = fingerprint;
            Cancel = CancellationTokenSource.CreateLinkedTokenSource(parent);
        }
    }

    private static string? TryOfferFingerprint(string certBase64)
    {
        try
        {
            return Convert.ToHexString(SHA256.HashData(Convert.FromBase64String(certBase64)));
        }
        catch (FormatException)
        {
            return null;
        }
    }

    public static async Task RunAsync(string owner, HostInvite invite, Func<string, CancellationToken, Task<bool>> approve,
        Func<string,Task> log, CancellationToken token, Func<bool>? allowDeviceAccess = null, Action<bool>? registrationChanged = null,
        CancellationToken stopPollingToken = default)
    {
        var running = new List<ActivePunch>();
        var seen = new Dictionary<string,long>();
        using var lifetime = CancellationTokenSource.CreateLinkedTokenSource(token);
        using var pollCts = stopPollingToken.CanBeCanceled
            ? CancellationTokenSource.CreateLinkedTokenSource(token, stopPollingToken)
            : CancellationTokenSource.CreateLinkedTokenSource(token);
        var pollToken = pollCts.Token;
        using var identity = PairedDisplaySecurity.LoadServerCertificate();
        var cert = Convert.ToBase64String(identity.RawData);
        try
        {
            while (!pollToken.IsCancellationRequested)
            {
                bool waited = false;
                for (int i = running.Count - 1; i >= 0; i--)
                {
                    if (running[i].Task.IsCompleted)
                    {
                        running[i].Cancel.Dispose();
                        running.RemoveAt(i);
                    }
                }
                bool atCapacity = running.Count >= 4;
                try
                {
                    using var request = invite.Post("host", owner, 2);
                    if (atCapacity)
                        request.Headers.TryAddWithoutValidation("X-PiuLink-Host-Busy", "1");
                    else
                        request.Headers.TryAddWithoutValidation("Prefer", "wait=2");
                    if (allowDeviceAccess is not null)
                        request.Headers.TryAddWithoutValidation("X-PiuLink-Public-Direct", allowDeviceAccess() ? "enabled" : "disabled");
                    request.Content = JsonContent.Create(new {hostId = invite.HostId, cert});
                    using var response = await HostInvite.DirectoryClient.SendAsync(request, pollToken);
                    registrationChanged?.Invoke(response.StatusCode is HttpStatusCode.OK or HttpStatusCode.NoContent);
                    waited = !atCapacity && response.IsSuccessStatusCode && response.Headers.TryGetValues("Preference-Applied", out var applied) && applied.Contains("wait=2");
                    if (response.StatusCode == HttpStatusCode.OK && !atCapacity)
                    {
                        var job = await response.Content.ReadFromJsonAsync<Pending>(Json, pollToken);
                        long now = DateTimeOffset.UtcNow.ToUnixTimeSeconds();
                        foreach(var id in seen.Where(p=>p.Value < now-120).Select(p=>p.Key).ToArray()) seen.Remove(id);
                        if (job != null && job.Offer.Id.Length == 32 && job.Offer.Id.All(char.IsAsciiHexDigit) &&
                            job.Offer.Time >= now-65 && job.Offer.Time <= now+45 && seen.TryAdd(job.Offer.Id,now))
                        {
                            var offerFingerprint = TryOfferFingerprint(job.Offer.Cert);
                            if (offerFingerprint is not null)
                            {
                                foreach (var existing in running)
                                {
                                    if (string.Equals(existing.Fingerprint, offerFingerprint, StringComparison.OrdinalIgnoreCase)
                                        && (!existing.Ready || running.Count >= 3))
                                    {
                                        existing.Cancel.Cancel();
                                    }
                                }
                            }
                            var slot = new ActivePunch(offerFingerprint, lifetime.Token);
                            slot.Task = ServeAsync(job, invite, identity, approve, log, slot, allowDeviceAccess);
                            running.Add(slot);
                        }
                    }
                    else if (!response.IsSuccessStatusCode) await Task.Delay(2500, pollToken);
                }
                catch (Exception) when (!pollToken.IsCancellationRequested)
                {
                    registrationChanged?.Invoke(false);
                    await Task.Delay(2500, pollToken);
                }
                if (!waited) await Task.Delay(1400, pollToken);
            }
        }
        catch(OperationCanceledException) when(pollToken.IsCancellationRequested) { }
        finally
        {
            registrationChanged?.Invoke(false);
            if (!token.IsCancellationRequested && stopPollingToken.IsCancellationRequested)
            {
                // Graceful handoff: cancel unestablished punch attempts, but let active
                // ready tunnels keep carrying live streams until they disconnect naturally.
                var activeReady = 0;
                foreach (var slot in running)
                {
                    if (!slot.Ready) slot.Cancel.Cancel();
                    else if (!slot.Task.IsCompleted) activeReady++;
                }
                if (activeReady > 0)
                    await log($"P2P handoff: draining {activeReady} active tunnel(s).");
            }
            else
            {
                lifetime.Cancel();
            }
            await Task.WhenAll(running.Select(slot => slot.Task));
            foreach (var slot in running) slot.Cancel.Dispose();
        }
    }

    private static async Task ServeAsync(Pending pending,HostInvite invite,X509Certificate2 identity,
        Func<string,CancellationToken,Task<bool>> approve,Func<string,Task> log,ActivePunch slot,Func<bool>? allowDeviceAccess)
    {
        var token = slot.Cancel.Token;
        try
        {
            var offer=pending.Offer;
            using var device = new X509Certificate2(Convert.FromBase64String(offer.Cert));
            using var publicKey = device.GetRSAPublicKey();
            var signed = Encoding.ASCII.GetBytes($"piulink-punch-v2\n{invite.Room}\n{offer.Id}\n{offer.Time}\n{offer.Wrapped}");
            if(publicKey == null || !publicKey.VerifyData(signed,Convert.FromBase64String(offer.Signature),
                HashAlgorithmName.SHA256,RSASignaturePadding.Pkcs1)) return;
            using var privateKey=identity.GetRSAPrivateKey();
            var secret=privateKey!.Decrypt(Convert.FromBase64String(offer.Wrapped),RSAEncryptionPadding.OaepSHA256);
            if(secret.Length!=32) return;
            if (allowDeviceAccess is not null)
            {
                // ICE only creates the path. The separate TLS exchange admits the device.
                if (!allowDeviceAccess()) return;
            }
            else if (!PairedDisplaySecurity.IsPaired(device) && !await approve(device.GetCertHashString(HashAlgorithmName.SHA256), token)) return;
            var lease = new {serviceBase=invite.ServiceBase,leaseId=offer.Id,ticket=pending.Ticket,transportKey=Convert.ToBase64String(secret).TrimEnd('=').Replace('+','-').Replace('/','_'),
                sourceClientId="source",hostClientId="host"};
            CryptographicOperations.ZeroMemory(secret);
            using var process = new Process {StartInfo = new(Path.Combine(AppContext.BaseDirectory,"piulink-direct.exe")) {
                RedirectStandardInput=true,RedirectStandardOutput=true, UseShellExecute=false,CreateNoWindow=true}};
            var fingerprint = FileTransferTls.Fingerprint(device);
            process.Start();
            int fileTransferPort = 0;
            try
            {
                await process.StandardInput.WriteLineAsync(JsonSerializer.Serialize(new
                {
                    role = "host",
                    clientId = "host",
                    lease,
                    reverseFileTransfer = true
                }));
                await process.StandardInput.FlushAsync();
                while (await process.StandardOutput.ReadLineAsync(token) is { } line)
                {
                    await log("P2P " + line);
                    SidecarEvent? output;
                    try { output = JsonSerializer.Deserialize<SidecarEvent>(line, Json); }
                    catch (JsonException) { continue; }
                    if (output is { Type: "ready" }) slot.Ready = true;
                    if (fileTransferPort == 0 && output is { Type: "ready", FileTransferPort: > 0 and <= 65535 })
                    {
                        fileTransferPort = output.FileTransferPort;
                        FileTransferSender.AddTunnelRoute(fingerprint, fileTransferPort);
                    }
                    // Older sidecars omit the controlled reason, but still emit type=error.
                    if (output?.Type == "error")
                        PiuLink.Diagnostics.DiagnosticUpload.ConnectionFailure("p2p", reason: output.Reason);
                }
            }
            finally
            {
                if (fileTransferPort != 0) FileTransferSender.RemoveTunnelRoute(fingerprint, fileTransferPort);
                process.StandardInput.Close();
                if(!process.HasExited) process.Kill();
                await process.WaitForExitAsync();
            }
        }
        catch(OperationCanceledException) when(token.IsCancellationRequested) { }
        catch(Exception ex) {PiuLink.Diagnostics.DiagnosticUpload.ConnectionFailure("p2p", ex); await log("P2P session failed: "+ex.GetType().Name);}
    }
}
