using System.Security.Cryptography;
using System.Text;
using PiuLink.Host.Core.Access;

namespace PiuLink.Host.Core.Tests;

internal static class DeviceAccessTests
{
    private const string Password = "a test connection password";

    public static Task Run()
    {
        var folder = Path.Combine(Path.GetTempPath(), $"piulink-device-access-{Guid.NewGuid():N}");
        var state = Path.Combine(folder, "devices.json");
        try
        {
            Verify(state);
            VerifyPublicRecovery(Path.Combine(folder, "recovery.json"));
        }
        finally { if (Directory.Exists(folder)) Directory.Delete(folder, recursive: true); }
        return Task.CompletedTask;
    }

    private static void VerifyPublicRecovery(string path)
    {
        var hostKey = Token();
        var authority = new DeviceAccessAuthority(hostKey, path);
        Require(!authority.EnablePublicWithRecoveryCode(new string('0', 32)), "Recovery was possible before enrollment.");
        var replaced = authority.PreparePublicRecoveryCode();
        var code = authority.PreparePublicRecoveryCode();
        Require(!File.ReadAllText(path).Contains(code, StringComparison.Ordinal), "The recovery code was stored in plaintext.");
        authority = new DeviceAccessAuthority(hostKey, path);
        Require(authority.HasPublicRecoveryCode && !authority.EnablePublicWithRecoveryCode(replaced),
            "Replacing the recovery code did not invalidate the old code.");
        Require(authority.EnablePublicWithRecoveryCode(code.ToLowerInvariant()), "The enrolled recovery code was rejected.");
        authority = new DeviceAccessAuthority(hostKey, path);
        Require(authority.PublicEnabled && !authority.HasPublicRecoveryCode, "Public access and code consumption were not saved together.");
        authority.SetPublicEnabled(false);
        Require(!authority.EnablePublicWithRecoveryCode(code), "The recovery code was accepted twice.");
        var revoked = authority.PreparePublicRecoveryCode();
        authority.RevokePublicRecoveryCode();
        Require(!authority.EnablePublicWithRecoveryCode(revoked), "A revoked recovery code was accepted.");
    }

    private static void Verify(string state)
    {
        var clock = new TestClock();
        var hostKey = Token();
        var authority = new DeviceAccessAuthority(hostKey, state, clock);
        using var tablet = ECDsa.Create(ECCurve.NamedCurves.nistP256);
        using var impostor = ECDsa.Create(ECCurve.NamedCurves.nistP256);
        using var unsupportedCurve = ECDsa.Create(ECCurve.NamedCurves.nistP384);
        var clientKey = tablet.ExportSubjectPublicKeyInfo();
        var fingerprint = Convert.ToHexString(SHA256.HashData(clientKey));
        var invitation = RandomNumberGenerator.GetBytes(32);
        var channel = new DeviceAccessChannel(Guid.NewGuid(), Guid.NewGuid(), Token(), false);

        Require(authority.IssueChallenge(channel) is null, "Setup incomplete must fail closed.");
        authority.SetPassword(Password);
        authority.SetInvitation(invitation, clock.GetUtcNow().AddMinutes(10));
        Check(Attempt(tablet), DeviceAccessStatus.InviteRequired);
        Check(Attempt(tablet, invite: invitation), DeviceAccessStatus.PasswordRequired);
        Check(Attempt(tablet, "wrong-password", invitation), DeviceAccessStatus.PasswordRejected);
        var added = Check(Attempt(tablet, Password, invitation), DeviceAccessStatus.Authorized);
        Require(authority.GetDevices() is [{ Trusted: false }], "Connection must never grant trust.");
        Require(!File.ReadAllText(state).Contains(Password, StringComparison.Ordinal), "Plaintext password was stored.");
        Require(!authority.ConsumeLaunchPermit(added, Token(), channel.RouteId), "Permit accepted for a different certificate.");
        Require(!authority.ConsumeLaunchPermit(added, channel.StreamCertificate, Guid.NewGuid()), "Permit accepted on another route.");
        Require(authority.BeginLaunchPreparation(added, channel.StreamCertificate, channel.RouteId, "first"), "First preparation rejected.");
        Require(!authority.BeginLaunchPreparation(added, channel.StreamCertificate, channel.RouteId, "other"), "Busy permit moved to another request.");
        Require(authority.BeginLaunchPreparation(added, channel.StreamCertificate, channel.RouteId, "first"), "Recovery retry rejected.");
        Require(authority.ConsumeLaunchPermit(added, channel.StreamCertificate, channel.RouteId), "Permit rejected for its route.");
        Require(!authority.ConsumeLaunchPermit(added, channel.StreamCertificate, channel.RouteId), "Permit accepted twice.");
        Check(Attempt(tablet), DeviceAccessStatus.PasswordRequired);
        Check(Attempt(tablet, Password), DeviceAccessStatus.Authorized);
        Check(Attempt(impostor, Password, invitation), DeviceAccessStatus.ProofRejected);
        Check(Attempt(unsupportedCurve, Password, invitation), DeviceAccessStatus.ProofRejected);

        Require(!authority.SetTrustFromLocalOwner(Token(), true), "Unregistered device acquired trust.");
        Require(authority.SetTrustFromLocalOwner(fingerprint, true), "Registered device could not acquire trust.");
        var nonce = authority.IssueChallenge(channel)!;
        var proof = Sign(tablet, hostKey, nonce, channel.StreamCertificate);
        Check(authority.Authorize(channel with { ConnectionId = Guid.NewGuid() }, clientKey, proof, null, null, null),
            DeviceAccessStatus.ProofRejected);
        Check(authority.Authorize(channel with { RouteId = Guid.NewGuid() }, clientKey, proof, null, null, null),
            DeviceAccessStatus.ProofRejected);
        Check(authority.Authorize(channel, clientKey, proof, null, null, null), DeviceAccessStatus.Authorized);
        Require(authority.IssueChallenge(channel) != nonce, "Nonce repeated.");
        Check(authority.Authorize(channel, clientKey, proof, null, null, null), DeviceAccessStatus.ProofRejected);

        var publicRoute = channel with { IsPublic = true, RouteId = Guid.NewGuid() };
        Require(authority.IssueChallenge(publicRoute) is null, "Public route was active by default.");
        authority.SetPublicEnabled(true);
        var reopened = new DeviceAccessAuthority(hostKey, state, clock);
        Require(reopened.PublicEnabled && reopened.IssueChallenge(publicRoute) is not null,
            "An enabled public route was lost when the host reopened its state.");
        var publicPermit = Check(Attempt(tablet, connection: publicRoute), DeviceAccessStatus.Authorized);
        authority.SetPublicEnabled(false);
        Require(!new DeviceAccessAuthority(hostKey, state, clock).PublicEnabled,
            "A disabled public route was restored when the host reopened its state.");
        authority.SetPublicEnabled(true);
        Require(!authority.ConsumeLaunchPermit(publicPermit, channel.StreamCertificate, publicRoute.RouteId), "Public permit survived disable.");

        var oldPermit = Check(Attempt(tablet), DeviceAccessStatus.Authorized);
        Require(authority.SetTrustFromLocalOwner(fingerprint, false), "Could not revoke trust.");
        Require(!authority.ConsumeLaunchPermit(oldPermit, channel.StreamCertificate, channel.RouteId), "Permit survived trust revocation.");
        Check(Attempt(tablet), DeviceAccessStatus.PasswordRequired);

        var pending = authority.IssueChallenge(channel)!;
        clock.Advance(TimeSpan.FromSeconds(31));
        Check(authority.Authorize(channel, clientKey, Sign(tablet, hostKey, pending, channel.StreamCertificate), null, Password, null),
            DeviceAccessStatus.ProofRejected);
        authority.CloseInvitation();
        var secondDevice = channel with { StreamCertificate = Token() };
        Check(Attempt(impostor, Password, invitation, secondDevice), DeviceAccessStatus.InviteRequired);
        authority.SetInvitation(invitation, clock.GetUtcNow());
        Check(Attempt(impostor, Password, invitation, secondDevice), DeviceAccessStatus.InviteRequired);

        Require(authority.SetTrustFromLocalOwner(fingerprint, true), "Could not restore trust.");
        var oldInstance = Check(Attempt(tablet), DeviceAccessStatus.Authorized);
        authority = new DeviceAccessAuthority(hostKey, state, clock);
        Require(!authority.ConsumeLaunchPermit(oldInstance, channel.StreamCertificate, channel.RouteId), "Permit survived process restart.");
        Require(authority.GetDevices() is [{ Trusted: true }], "Trusted device identity was lost on restart.");
        Check(Attempt(tablet), DeviceAccessStatus.Authorized);

        Require(authority.RemoveDeviceFromLocalOwner(fingerprint), "Could not remove device.");
        Check(Attempt(tablet, Password), DeviceAccessStatus.InviteRequired);
        Require(authority.GetDevices().Length == 0, "Removed device remains registered.");
        authority.SetInvitation(invitation, clock.GetUtcNow().AddMinutes(10));
        var expiring = Check(Attempt(tablet, Password, invitation), DeviceAccessStatus.Authorized);
        clock.Advance(TimeSpan.FromSeconds(46));
        Require(!authority.ConsumeLaunchPermit(expiring, channel.StreamCertificate, channel.RouteId), "Expired permit accepted.");
        for (var i = 0; i < 12; i++)
            Check(Attempt(tablet, "wrong-password"), DeviceAccessStatus.PasswordRejected);
        Check(Attempt(tablet, Password), DeviceAccessStatus.RateLimited);
        clock.Advance(TimeSpan.FromMinutes(1));
        Check(Attempt(tablet, Password), DeviceAccessStatus.Authorized);
        return;

        DeviceAccessResult Attempt(ECDsa identity, string? password = null, byte[]? invite = null, DeviceAccessChannel? connection = null)
        {
            var target = connection ?? channel;
            var challenge = authority.IssueChallenge(target) ?? throw new InvalidOperationException("Challenge unavailable.");
            return authority.Authorize(target, identity.ExportSubjectPublicKeyInfo(),
                Sign(identity, hostKey, challenge, target.StreamCertificate), "Tablet", password, invite);
        }
    }

    private static byte[] Sign(ECDsa key, string host, string nonce, string certificate) =>
        key.SignData(Encoding.ASCII.GetBytes($"piulink-device-access-v1\n{host}\n{nonce}\n{certificate}"),
            HashAlgorithmName.SHA256, DSASignatureFormat.Rfc3279DerSequence);

    private static string Token() => Convert.ToHexString(RandomNumberGenerator.GetBytes(32));

    private static string? Check(DeviceAccessResult result, DeviceAccessStatus expected)
    {
        Require(result.Status == expected, $"Expected {expected}, got {result.Status}.");
        Require((result.LaunchPermit is not null) == (expected == DeviceAccessStatus.Authorized), "Unexpected permit status.");
        return result.LaunchPermit;
    }

    private static void Require(bool condition, string message)
    {
        if (!condition) throw new InvalidOperationException(message);
    }

    private sealed class TestClock : TimeProvider
    {
        private long _timestamp;
        public override long TimestampFrequency => TimeSpan.TicksPerSecond;
        public override long GetTimestamp() => _timestamp;
        public override DateTimeOffset GetUtcNow() => DateTimeOffset.UnixEpoch.AddTicks(_timestamp);
        public void Advance(TimeSpan duration) => _timestamp += duration.Ticks;
    }
}
