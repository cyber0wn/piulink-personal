using System.Net.Security;
using System.Security.Authentication;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using PiuLink.Rendezvous;

namespace PiuLink.Host.Core.Access;

/// <summary>Runs enrollment authentication only. The caller supplies the server-observed route and enforces its permit in the engine.</summary>
public sealed class DeviceAccessEndpoint(DeviceAccessAuthority authority,
    Func<X509Certificate2, DeviceAccessChannel, string?, DeviceAccessResult, CancellationToken, Task<bool>>? onAuthorized = null,
    Func<string, string, CancellationToken, Task<OwnerDecision>>? confirmOwner = null,
    Action<string, string>? notify = null, Action<string>? invitationPresented = null,
    SemaphoreSlim? enrollmentGate = null,
    Func<DeviceAccessResult, CancellationToken, Task<bool>>? beforePersist = null,
    Func<string, bool?>? isCertificatePaired = null)
{
    public async Task HandleAsync(Stream transport, X509Certificate2 hostCertificate, Guid routeId, bool isPublic,
        CancellationToken cancellationToken = default)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        deadline.CancelAfter(TimeSpan.FromSeconds(8));
        var token = deadline.Token;

        var marker = new byte[1];
        await transport.ReadExactlyAsync(marker, token).ConfigureAwait(false);
        if (marker[0] != DeviceAccessProtocol.ProtocolMarker)
            throw new InvalidDataException("Unknown device authentication protocol.");

        // An unregistered certificate can establish this encrypted enrollment channel.
        // It is not recognized as an authorized device until the challenge and password checks finish.
        using var tls = new SslStream(transport, leaveInnerStreamOpen: true, (_, peer, _, _) => peer is not null);
        await tls.AuthenticateAsServerAsync(new SslServerAuthenticationOptions
        {
            ServerCertificate = hostCertificate,
            ClientCertificateRequired = true,
            EnabledSslProtocols = SslProtocols.Tls12 | SslProtocols.Tls13,
            CertificateRevocationCheckMode = X509RevocationMode.NoCheck,
            AllowTlsResume = false
        }, token).ConfigureAwait(false);
        if (tls.RemoteCertificate is not { } peer) throw new AuthenticationException("Missing streaming certificate.");

        var channel = new DeviceAccessChannel(Guid.NewGuid(), routeId,
            Convert.ToHexString(SHA256.HashData(peer.GetRawCertData())), isPublic);

        try
        {
            var nonce = authority.IssueChallenge(channel, confirmOwner is not null);
            await DeviceAccessProtocol.WriteAsync(tls, new DeviceAccessProtocol.Challenge(nonce), token).ConfigureAwait(false);
            if (nonce is null) return;

            var proof = await DeviceAccessProtocol.ReadAsync<DeviceAccessProtocol.Proof>(tls, token).ConfigureAwait(false);
            var invitationTag = proof.Invitation is { Length: 32 } invitation
                ? Convert.ToHexString(SHA256.HashData(invitation)) : null;
            void PresentInvitation()
            {
                if (invitationTag == null) return;
                invitationPresented?.Invoke(invitationTag);
                invitationTag = null;
            }
            DeviceAccessResult result;
            bool deferEnrollment = onAuthorized is not null;
            try
            {
                if (proof.RequestApproval && confirmOwner is not null)
                {
                    deadline.CancelAfter(DeviceAccessAuthority.OwnerApprovalTimeout + TimeSpan.FromSeconds(8));
                    using var approval = CancellationTokenSource.CreateLinkedTokenSource(token);
                    approval.CancelAfter(DeviceAccessAuthority.OwnerApprovalTimeout);
                    try
                    {
                        result = await authority.RequestApprovalAsync(channel, proof.Key ?? [], proof.Signature ?? [],
                            proof.Name, proof.Invitation, proof.DirectAddress, async (name, key, ct) => {
                                PresentInvitation();
                                using var monitorStop = CancellationTokenSource.CreateLinkedTokenSource(token);
                                var peerMonitor = WatchApprovalPeerAsync(tls, deadline, monitorStop.Token);
                                try
                                {
                                    return await confirmOwner(name, key, ct).ConfigureAwait(false);
                                }
                                finally
                                {
                                    monitorStop.Cancel();
                                    await peerMonitor.ConfigureAwait(false);
                                }
                            }, approval.Token, deferEnrollment).ConfigureAwait(false);
                    }
                    catch (OperationCanceledException) when (approval.IsCancellationRequested && !token.IsCancellationRequested)
                    {
                        result = new(DeviceAccessStatus.ApprovalTimedOut);
                    }
                    token.ThrowIfCancellationRequested();
                }
                else
                    result = authority.Authorize(channel, proof.Key ?? [], proof.Signature ?? [], proof.Name, proof.Password, proof.Invitation,
                        proof.DirectAddress, deferEnrollment);
            }
            finally
            {
                if (proof.Invitation is not null) CryptographicOperations.ZeroMemory(proof.Invitation);
            }
            if (result.Status is DeviceAccessStatus.Authorized or DeviceAccessStatus.PasswordRequired) PresentInvitation();
            if (result.Status == DeviceAccessStatus.Authorized && onAuthorized is not null)
            {
                var permit = result.LaunchPermit!;
                bool gateHeld = false;
                try
                {
                    if (enrollmentGate is not null)
                    {
                        await enrollmentGate.WaitAsync(token).ConfigureAwait(false);
                        gateHeld = true;
                    }
                    using var clientCertificate = new X509Certificate2(peer);
                    var device = authority.PendingEnrollment(permit);
                    if (device is null || (beforePersist is not null && !await beforePersist(result, token).ConfigureAwait(false)) ||
                        !authority.PersistEnrollment(permit, out var previous))
                    {
                        result = new(DeviceAccessStatus.Unavailable);
                    }
                    else
                    {
                        // A durable owner exists before the engine can store the certificate.
                        // The launch permit stays unusable until the engine has acknowledged it.
                        bool paired;
                        try { paired = await onAuthorized(clientCertificate, channel, proof.Name, result, token).ConfigureAwait(false); }
                        catch
                        {
                            // A lost acknowledgement can follow a successful engine write. Retain the
                            // authorized owner in that case, including when the engine store is unreadable.
                            if (isCertificatePaired?.Invoke(channel.StreamCertificate) == false)
                                authority.UndoEnrollment(device, previous);
                            throw;
                        }
                        if (!paired) authority.UndoEnrollment(device, previous);
                        if (!paired || !authority.CompleteEnrollment(permit)) result = new(DeviceAccessStatus.Unavailable);
                    }
                }
                finally
                {
                    authority.DiscardEnrollment(permit);
                    if (gateHeld) enrollmentGate!.Release();
                }
            }
            if (result.Status == DeviceAccessStatus.Authorized && proof.Key is not null && notify is not null)
            {
                var device = authority.GetDevices().FirstOrDefault(d => d.KeyFingerprint == DeviceProof.Fingerprint(proof.Key));
                if (device is not null) notify($"{device.Name} · {device.KeyFingerprint[..12]}", result.Method == "trusted" ? "信任设备免密" : result.Method == "once" ? "主机仅允许本次" : "连接密码");
            }
            await DeviceAccessProtocol.WriteAsync(tls, new DeviceAccessProtocol.Reply(result.Status.ToString(), result.LaunchPermit, result.Method), token)
                .ConfigureAwait(false);
        }
        finally { authority.EndChallenge(channel.ConnectionId); }
    }

    private static async Task WatchApprovalPeerAsync(Stream tls, CancellationTokenSource deadline, CancellationToken stop)
    {
        try
        {
            // The client sends no further data while awaiting the approval reply.
            await tls.ReadAsync(new byte[1], stop).ConfigureAwait(false);
        }
        catch (OperationCanceledException) when (stop.IsCancellationRequested) { return; }
        catch (IOException) { }
        if (!stop.IsCancellationRequested)
            deadline.Cancel();
    }
}
