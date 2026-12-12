using System.Net;
using System.Net.Sockets;
using System.Runtime.Versioning;
using System.Security.Authentication;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using PiuLink.Client.Core.Networking;
using PiuLink.Host.Core.Access;
using PiuLink.Rendezvous;

namespace PiuLink.Host.Core.Tests;

internal static class DeviceAccessTlsTests
{
    public static async Task Run()
    {
        const string password = "a test connection password";
        var name = $"PiuLink TLS Test {Guid.NewGuid():N}";
        var folder = Path.Combine(Path.GetTempPath(), $"piulink-device-tls-{Guid.NewGuid():N}");
        var route = Guid.NewGuid();
        var invite = RandomNumberGenerator.GetBytes(32);
        var listener = new TcpListener(IPAddress.Loopback, 0);
        try
        {
            using var serverCertificate = Certificate("Host");
            using var clientCertificate = Certificate("Tablet");
            var hostKey = Convert.ToHexString(SHA256.HashData(serverCertificate.PublicKey.ExportSubjectPublicKeyInfo()));
            using var deviceKey = new TestDeviceKey(name);
            using var copiedDevice = new TestDeviceKey($"{name} copy");
            var streamCertificate = clientCertificate.GetCertHashString(HashAlgorithmName.SHA256);
            var fingerprint = Convert.ToHexString(SHA256.HashData(deviceKey.GetPublicKey()));
            var expectedApprovalKey = fingerprint;
            var clock = new ApprovalClock();
            var authority = new DeviceAccessAuthority(hostKey, Path.Combine(folder, "devices.json"), clock);

            authority.SetInvitation(invite, DateTimeOffset.UtcNow.AddMinutes(10));
            var allow = false;
            var approved = OwnerDecision.AllowOnce;
            var engineReady = true;
            string? certificateToRevoke = null;
            Action? beforeDecision = null;
            TaskCompletionSource? waitingForOwner = null;
            TaskCompletionSource? canceledOnHost = null;
            string? notifiedInvite = null;
            var endpoint = new DeviceAccessEndpoint(authority, onAuthorized: (_, channel, _, result, _) =>
            {
                var durable = new DeviceAccessAuthority(hostKey, Path.Combine(folder, "devices.json"), clock);
                Require(durable.GetDevices().Any(d => d.StreamCertificate == channel.StreamCertificate),
                    "Engine enrollment ran before its authenticated owner was durable.");
                certificateToRevoke = result.PreviousStreamCertificate;
                Require(!authority.ConsumeLaunchPermit(result.LaunchPermit, channel.StreamCertificate, channel.RouteId),
                    "The launch permit became usable before engine enrollment.");
                return Task.FromResult(engineReady);
            }, confirmOwner: async (name, key, token) => {
                beforeDecision?.Invoke();
                if (waitingForOwner is { } waiting)
                {
                    waiting.SetResult();
                    try { await Task.Delay(Timeout.InfiniteTimeSpan, token); }
                    finally { canceledOnHost?.TrySetResult(); }
                }
                return allow && name == "Tablet" && key == expectedApprovalKey && !token.IsCancellationRequested ? approved : OwnerDecision.Decline;
            }, invitationPresented: tag => notifiedInvite = tag);
            listener.Start();
            allow = true;
            var attendedOnly = await Connect(deviceKey, hostKey, null, null, true, true);
            Require(attendedOnly.Method == "once", "An owner could not approve without a configured password.");
            var reloaded = new DeviceAccessAuthority(hostKey, Path.Combine(folder, "devices.json"), clock);
            Require(!reloaded.HasPassword && !reloaded.GetDevices().Single().Trusted, "Reload changed attended-only access.");
            Require(authority.RemoveDeviceFromLocalOwner(fingerprint), "Could not reset attended-only fixture.");
            allow = false;
            authority.SetPassword(password);
            authority.SetInvitation(invite, DateTimeOffset.UtcNow.AddMinutes(10));

            try
            {
                var wrongPin = Convert.ToHexString(RandomNumberGenerator.GetBytes(32));
                await Connect(deviceKey, wrongPin, password, invite);
                throw new InvalidOperationException("Credentials were sent to the wrong host.");
            }
            catch (AuthenticationException) { }
            Require(authority.GetDevices().Length == 0, "Wrong server pin registered a device.");

            notifiedInvite = null;
            Require((await Connect(deviceKey, hostKey, null, invite)).Status == "PasswordRequired", "Initial password prompt missing.");
            Require(notifiedInvite == Convert.ToHexString(SHA256.HashData(invite)), "QR remained open while waiting for a password.");
            var declined = await Connect(deviceKey, hostKey, null, null, true, true);
            Require(declined.Status == "Declined" && !declined.CanEnterPassword, "IP request ignored owner refusal.");
            Require(authority.GetDevices().Length == 0, "Denied IP request registered a device.");
            waitingForOwner = new(TaskCreationOptions.RunContinuationsAsynchronously);
            canceledOnHost = new(TaskCreationOptions.RunContinuationsAsynchronously);
            using (var disconnect = new CancellationTokenSource())
            {
                var request = Connect(deviceKey, hostKey, null, null, true, true, disconnect.Token);
                await waitingForOwner.Task.WaitAsync(TimeSpan.FromSeconds(4));
                disconnect.Cancel();
                await canceledOnHost.Task.WaitAsync(TimeSpan.FromSeconds(4));
                try { await request; }
                catch (OperationCanceledException) { }
            }
            waitingForOwner = null;
            canceledOnHost = null;
            Require(authority.GetDevices().Length == 0, "Canceled approval registered a device.");
            beforeDecision = () => throw new IOException("Approval connection closed without an owner reply.");
            var noReply = await Connect(deviceKey, hostKey, null, invite, true);
            Require(noReply.Status == "ApprovalInterrupted" && noReply.CanEnterPassword && noReply.LaunchPermit is null,
                "An unanswered approval should return to password entry.");
            beforeDecision = null;
            var resumed = await Connect(deviceKey, hostKey, password, invite);
            Require(resumed.Method == "password" && authority.ConsumeLaunchPermit(resumed.LaunchPermit, streamCertificate, route),
                "The same invitation could not start a password-authorized session after unanswered approval.");
            Require(authority.RemoveDeviceFromLocalOwner(fingerprint), "Could not reset the password fallback fixture.");
            allow = true;
            beforeDecision = () => clock.Advance(TimeSpan.FromSeconds(61));
            Require((await Connect(deviceKey, hostKey, null, null, true, true)).Status == "ProofRejected", "Expired approval issued a permit.");
            beforeDecision = () => authority.SetPassword(password);
            Require((await Connect(deviceKey, hostKey, null, null, true, true)).Status == "ProofRejected", "Password change did not cancel pending approval.");
            beforeDecision = () => clock.Advance(TimeSpan.FromSeconds(31));
            var once = await Connect(deviceKey, hostKey, null, null, true, true);
            beforeDecision = null;
            Require(authority.ConsumeLaunchPermit(once.LaunchPermit, streamCertificate, route), "Owner approval did not issue a permit.");
            Require(!authority.ConsumeLaunchPermit(once.LaunchPermit, streamCertificate, route), "Single approval was reusable.");
            Require((await Connect(deviceKey, hostKey, null, null)).Status == "PasswordRequired", "Single approval trusted the device.");
            Require(authority.RemoveDeviceFromLocalOwner(fingerprint), "Test device could not be reset.");
            approved = OwnerDecision.TrustDevice;
            engineReady = false;
            var unavailable = await Connect(deviceKey, hostKey, null, null, true, true);
            Require(unavailable.Status == "Unavailable" && unavailable.LaunchPermit is null,
                "Failed engine enrollment returned a permit.");
            Require(authority.GetDevices().Length == 0 &&
                new DeviceAccessAuthority(hostKey, Path.Combine(folder, "devices.json"), clock).GetDevices().Length == 0,
                "Failed engine enrollment retained the approved device or its trust.");
            engineReady = true;
            var permanent = await Connect(deviceKey, hostKey, null, null, true, true);
            Require(permanent.Method == "trusted" && authority.GetDevices().Single().Trusted, "Local trust decision was lost.");
            Require((await Connect(deviceKey, hostKey, null, null)).Method == "trusted", "Trusted reconnect prompted again.");
            Require(authority.RemoveDeviceFromLocalOwner(fingerprint), "Could not remove trusted fixture.");
            approved = OwnerDecision.AllowOnce;
            notifiedInvite = null;
            var directPassword = await Connect(deviceKey, hostKey, password, null, false, true);
            Require(authority.ConsumeLaunchPermit(directPassword.LaunchPermit, streamCertificate, route), "IP and password failed.");
            Require(authority.RemoveDeviceFromLocalOwner(fingerprint), "IP device could not be reset.");
            Require(notifiedInvite == null, "Direct address authorization acknowledged a QR invitation.");
            var first = await Connect(deviceKey, hostKey, password, invite);
            Require(notifiedInvite == Convert.ToHexString(SHA256.HashData(invite)), "Authorized invitation was not acknowledged.");
            Require(first.Status == "Authorized", "First connection failed.");
            Require(authority.ConsumeLaunchPermit(first.LaunchPermit, streamCertificate, route), "First launch permit was not valid.");
            Require((await Connect(deviceKey, hostKey, null, null)).Status == "PasswordRequired", "Trust was enabled automatically.");

            Require(authority.SetTrustFromLocalOwner(fingerprint, true), "Cannot set trust on a registered device.");
            Require((await Connect(copiedDevice, hostKey, null, invite)).Status == "ProofRejected",
                "Copying the streaming certificate was sufficient to bypass protected device identity.");
            var trusted = await Connect(deviceKey, hostKey, null, null);
            Require(trusted.Status == "Authorized", "Trusted device was rejected.");
            Require(authority.ConsumeLaunchPermit(trusted.LaunchPermit, streamCertificate, route), "Trusted launch permit was not valid.");
            Require(!authority.ConsumeLaunchPermit(trusted.LaunchPermit, streamCertificate, route), "Trusted permit could be replayed.");
            Require(authority.SetTrustFromLocalOwner(fingerprint, false), "Cannot cancel trust.");
            Require((await Connect(deviceKey, hostKey, null, null)).Status == "PasswordRequired", "Canceled trust still bypassed password.");

            Require(authority.CheckConfiguredPasswordRateLimited(password) == LocalPasswordCheckStatus.Matched, "Local password verification failed.");
            for (var attempt = 0; attempt < 12; attempt++)
            {
                Require(authority.CheckConfiguredPasswordRateLimited("wrong-password") == LocalPasswordCheckStatus.Rejected,
                    "Invalid local password was not rejected.");
            }
            Require(authority.CheckConfiguredPasswordRateLimited("wrong-password") == LocalPasswordCheckStatus.RateLimited,
                "Local password verification did not rate-limit.");
            Require(authority.CheckConfiguredPasswordRateLimited(password) == LocalPasswordCheckStatus.RateLimited,
                "Rate-limited window still allowed password verification.");
            clock.Advance(TimeSpan.FromMinutes(1));
            Require(authority.CheckConfiguredPasswordRateLimited(password) == LocalPasswordCheckStatus.Matched,
                "Rate-limited local password did not recover after window expiry.");

            // Rebinding after stream certificate rotation or device key rotation.
            Require(authority.SetTrustFromLocalOwner(fingerprint, true), "Could not re-enable trust for rebind check.");
            using var rotatedCertificate = Certificate("Tablet Rotated");
            var rotatedCertThumb = rotatedCertificate.GetCertHashString(HashAlgorithmName.SHA256);
            Require((await ConnectWithCert(deviceKey, rotatedCertificate, hostKey, null, null)).Status == "ProofRejected",
                "Silent passwordless connect with a rotated certificate was not rejected.");
            var reboundByPassword = await ConnectWithCert(deviceKey, rotatedCertificate, hostKey, password, null);
            Require(certificateToRevoke == streamCertificate, "Rotation must revoke the previous engine pairing before committing the replacement.");
            Require(reboundByPassword.Status == "Authorized" &&
                authority.ConsumeLaunchPermit(reboundByPassword.LaunchPermit, rotatedCertThumb, route),
                "Valid password could not rebind the same device key to a new certificate.");
            Require(authority.GetDevices().Single(d => d.KeyFingerprint == fingerprint).StreamCertificate == rotatedCertThumb,
                "Stored certificate was not updated after password rebind.");
            Require(!authority.GetDevices().Single(d => d.KeyFingerprint == fingerprint).Trusted,
                "Trust survived unexpected certificate rotation.");

            // Different device key claiming an existing stream certificate still rejects password-only,
            // and rebinds only after explicit host owner approval.
            using var replacementKey = new TestDeviceKey($"{name} replacement");
            var replacementFp = Convert.ToHexString(SHA256.HashData(replacementKey.GetPublicKey()));
            Require((await ConnectWithCert(replacementKey, rotatedCertificate, hostKey, password, null)).Status == "ProofRejected",
                "Different key with existing certificate was allowed without owner approval.");
            expectedApprovalKey = replacementFp;
            allow = true;
            approved = OwnerDecision.AllowOnce;
            var reboundByOwner = await ConnectWithCert(replacementKey, rotatedCertificate, hostKey, null, null, true, true, "Tablet");
            allow = false;
            Require(reboundByOwner.Status == "Authorized" &&
                authority.ConsumeLaunchPermit(reboundByOwner.LaunchPermit, rotatedCertThumb, route),
                "Owner approval could not rebind a new device key to an existing certificate.");
            Require(authority.GetDevices().All(d => d.KeyFingerprint != fingerprint) &&
                authority.GetDevices().Single(d => d.KeyFingerprint == replacementFp).StreamCertificate == rotatedCertThumb,
                "Old device binding was not replaced on owner-approved key rotation.");
            return;

            Task<DeviceAccessClientResult> Connect(TestDeviceKey key, string expectedHost, string? suppliedPassword, byte[]? suppliedInvite, bool ask = false, bool direct = false,
                CancellationToken cancellation = default) =>
                ConnectWithCert(key, clientCertificate, expectedHost, suppliedPassword, suppliedInvite, ask, direct, "Tablet", cancellation);

            async Task<DeviceAccessClientResult> ConnectWithCert(TestDeviceKey key, X509Certificate2 cert, string expectedHost, string? suppliedPassword, byte[]? suppliedInvite, bool ask = false, bool direct = false,
                string deviceLabel = "Tablet", CancellationToken cancellation = default)
            {
                using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(10));
                using var clientTimeout = CancellationTokenSource.CreateLinkedTokenSource(timeout.Token, cancellation);
                var accepted = ServeAsync(timeout.Token);
                using var client = new TcpClient();
                try
                {
                    await client.ConnectAsync((IPEndPoint)listener.LocalEndpoint, timeout.Token);
                    return await DeviceAccessClient.AuthorizeAsync(client.GetStream(), expectedHost,
                        cert, (nonce, pin, _) => Task.FromResult((key.GetPublicKey(), key.Sign(expectedHost, nonce, pin))),
                        deviceLabel, suppliedPassword, suppliedInvite, clientTimeout.Token, ask, direct);
                }
                finally
                {
                    client.Close();
                    await accepted;
                }
            }

            async Task ServeAsync(CancellationToken token)
            {
                using var connection = await listener.AcceptTcpClientAsync(token);
                try { await endpoint.HandleAsync(connection.GetStream(), serverCertificate, route, false, token); }
                catch (Exception error) when (error is IOException or AuthenticationException or OperationCanceledException) { }
            }
        }
        finally
        {
            listener.Stop();
            if (OperatingSystem.IsWindows())
            {
                RemoveTestKey(name);
                RemoveTestKey($"{name} copy");
                RemoveTestKey($"{name} replacement");
            }
            if (Directory.Exists(folder)) Directory.Delete(folder, recursive: true);
        }
    }

    private sealed class TestDeviceKey(string name) : IDisposable
    {
        private readonly WindowsDeviceKey? windows = OperatingSystem.IsWindows() ? WindowsDeviceKey.OpenOrCreate(name) : null;
        private readonly ECDsa? portable = OperatingSystem.IsWindows() ? null : ECDsa.Create(ECCurve.NamedCurves.nistP256);

        public byte[] GetPublicKey() => OperatingSystem.IsWindows() ? windows!.GetPublicKey() : portable!.ExportSubjectPublicKeyInfo();

        public byte[] Sign(string host, string nonce, string certificate) => OperatingSystem.IsWindows()
            ? windows!.SignChallenge(host, nonce, certificate)
            : portable!.SignData(DeviceProof.Transcript(host, nonce, certificate), HashAlgorithmName.SHA256,
                DSASignatureFormat.Rfc3279DerSequence);

        public void Dispose()
        {
            if (OperatingSystem.IsWindows()) windows!.Dispose();
            portable?.Dispose();
        }
    }

    private sealed class ApprovalClock : TimeProvider
    {
        private long ticks;
        public override long TimestampFrequency => TimeSpan.TicksPerSecond;
        public override long GetTimestamp() => Interlocked.Read(ref ticks);
        public void Advance(TimeSpan interval) => Interlocked.Add(ref ticks, interval.Ticks);
    }

    private static X509Certificate2 Certificate(string name)
    {
        using var key = RSA.Create(2048);
        using var issued = new CertificateRequest($"CN={name}", key, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1)
            .CreateSelfSigned(DateTimeOffset.UtcNow.AddMinutes(-1), DateTimeOffset.UtcNow.AddDays(1));
        return new X509Certificate2(issued.Export(X509ContentType.Pkcs12), (string?)null, X509KeyStorageFlags.UserKeySet);
    }

    [SupportedOSPlatform("windows")]
    private static void RemoveTestKey(string name)
    {
        foreach (var provider in new[] { CngProvider.MicrosoftPlatformCryptoProvider, CngProvider.MicrosoftSoftwareKeyStorageProvider })
        {
            bool exists;
            try { exists = CngKey.Exists(name, provider); }
            catch (CryptographicException) when (provider == CngProvider.MicrosoftPlatformCryptoProvider) { continue; }
            if (!exists) continue;
            using var key = CngKey.Open(name, provider);
            key.Delete();
        }
    }

    private static void Require(bool condition, string message)
    {
        if (!condition) throw new InvalidOperationException(message);
    }
}
