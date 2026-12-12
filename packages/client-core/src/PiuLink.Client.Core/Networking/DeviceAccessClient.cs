using System.Net.Security;
using System.Runtime.Versioning;
using System.Security.Authentication;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using PiuLink.Rendezvous;

namespace PiuLink.Client.Core.Networking;

public sealed record DeviceAccessClientResult(string Status, string? LaunchPermit)
{
    internal byte[]? PeerCertificate { get; init; }
    public string? Method { get; init; }
    public bool CanEnterPassword => Status is "PasswordRequired" or "PasswordRejected" or "ApprovalTimedOut" or "ApprovalInterrupted";
    public override string ToString() => Status;
}

public static class DeviceAccessClient
{
    private static readonly TimeSpan OwnerApprovalResponseTimeout = TimeSpan.FromSeconds(70);
    private static readonly TimeSpan LegacyApprovalCloseThreshold = TimeSpan.FromSeconds(24);

    [SupportedOSPlatform("windows")]
    public static Task<DeviceAccessClientResult> AuthorizeAsync(Stream transport, string hostKey,
        X509Certificate2 streamIdentity, WindowsDeviceKey deviceKey, string? deviceName, string? password,
        byte[]? invitation, CancellationToken cancellationToken = default, bool requestApproval = false, bool directAddress = false)
        => AuthorizeAsync(transport, hostKey, streamIdentity, (nonce, streamPin, _) =>
            Task.FromResult((deviceKey.GetPublicKey(), deviceKey.SignChallenge(hostKey, nonce, streamPin))),
            deviceName, password, invitation, cancellationToken, requestApproval, directAddress);

    internal static async Task<DeviceAccessClientResult> AuthorizeAsync(Stream transport, string hostKey,
        X509Certificate2 streamIdentity, Func<string,string,CancellationToken,Task<(byte[] Key, byte[] Signature)>> sign,
        string? deviceName, string? password, byte[]? invitation, CancellationToken cancellationToken,
        bool requestApproval, bool directAddress)
    {
        if (!DeviceProof.IsFingerprint(hostKey)) throw new ArgumentException("Invalid host public key pin.", nameof(hostKey));

        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        deadline.CancelAfter(TimeSpan.FromSeconds(requestApproval ? 32 : 8));
        var token = deadline.Token;
        await transport.WriteAsync(new byte[] { DeviceAccessProtocol.ProtocolMarker }, token).ConfigureAwait(false);
        using var tls = new SslStream(transport, leaveInnerStreamOpen: true, (_, cert, _, _) =>
            cert is not null && DeviceAccessProtocol.HostKey(cert) == hostKey);

        await tls.AuthenticateAsClientAsync(new SslClientAuthenticationOptions
        {
            TargetHost = "piulink-device-access",
            ClientCertificates = [streamIdentity],
            EnabledSslProtocols = SslProtocols.Tls12 | SslProtocols.Tls13,
            CertificateRevocationCheckMode = X509RevocationMode.NoCheck,
            AllowTlsResume = false
        }, token).ConfigureAwait(false);

        var challenge = await DeviceAccessProtocol.ReadAsync<DeviceAccessProtocol.Challenge>(tls, token).ConfigureAwait(false);
        if (challenge.Nonce is null) return new("Unavailable", null);
        if (!DeviceProof.IsFingerprint(challenge.Nonce)) throw new InvalidDataException("Invalid device access challenge.");
        var streamFingerprint = streamIdentity.GetCertHashString(HashAlgorithmName.SHA256);
        var signed = await sign(challenge.Nonce, streamFingerprint, token).ConfigureAwait(false);
        var proof = new DeviceAccessProtocol.Proof(signed.Key, signed.Signature, deviceName, password, invitation, requestApproval, directAddress);
        await DeviceAccessProtocol.WriteAsync(tls, proof, token).ConfigureAwait(false);
        using var approvalDeadline = requestApproval ? CancellationTokenSource.CreateLinkedTokenSource(cancellationToken) : null;
        approvalDeadline?.CancelAfter(OwnerApprovalResponseTimeout);
        var waitStarted = System.Diagnostics.Stopwatch.GetTimestamp();
        DeviceAccessProtocol.Reply reply;
        try
        {
            reply = await DeviceAccessProtocol.ReadAsync<DeviceAccessProtocol.Reply>(tls, approvalDeadline?.Token ?? token).ConfigureAwait(false);
        }
        catch (OperationCanceledException) when (requestApproval && !cancellationToken.IsCancellationRequested)
        {
            return new("ApprovalTimedOut", null);
        }
        catch (IOException) when (requestApproval && !cancellationToken.IsCancellationRequested)
        {
            // Older hosts may close TLS without writing an explicit result.
            var expired = System.Diagnostics.Stopwatch.GetElapsedTime(waitStarted) >= LegacyApprovalCloseThreshold;
            return new(expired ? "ApprovalTimedOut" : "ApprovalInterrupted", null);
        }
        if (reply.Status == "Authorized" ? !DeviceProof.IsFingerprint(reply.LaunchPermit) : reply.LaunchPermit is not null)
            throw new InvalidDataException("Invalid device access reply.");
        return new(reply.Status, reply.LaunchPermit) { Method = reply.Method,
            PeerCertificate = reply.Status == "Authorized" ? tls.RemoteCertificate?.GetRawCertData() : null };
    }
}
