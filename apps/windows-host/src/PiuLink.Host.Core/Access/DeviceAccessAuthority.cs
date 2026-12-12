using System.Security.Cryptography;
using System.Text;
using PiuLink.Rendezvous;

namespace PiuLink.Host.Core.Access;

public enum OwnerDecision { Decline, AllowOnce, TrustDevice }

public enum DeviceAccessStatus
{
    Authorized,
    Unavailable,
    InviteRequired,
    PasswordRequired,
    PasswordRejected,
    ProofRejected,
    RouteDisabled,
    RateLimited,
    DeviceLimit,
    Declined,
    ApprovalTimedOut
}

public enum LocalPasswordCheckStatus
{
    NotConfigured,
    Matched,
    Rejected,
    RateLimited
}

public sealed record DeviceAccessResult(DeviceAccessStatus Status, string? LaunchPermit = null, string? Method = null)
{
    [System.Text.Json.Serialization.JsonIgnore]
    public string? PreviousStreamCertificate { get; init; }

    public override string ToString() => Status.ToString();
}

public sealed record ConnectedDevice(string KeyFingerprint, string StreamCertificate, string Name,
    DateTimeOffset LastConnected, bool Trusted)
{
    [System.Text.Json.Serialization.JsonIgnore]
    public string DisplayLabel => $"{Name} · {KeyFingerprint[..12]}";
}

/// <summary>Values are assigned by the server from a pinned TLS connection and authenticated stream route.</summary>
public sealed record DeviceAccessChannel(Guid ConnectionId, Guid RouteId,
    string StreamCertificate, bool IsPublic);

/// <summary>Issues one-use permits after checking device key possession and the host's access settings.</summary>
public sealed class DeviceAccessAuthority
{
    private static readonly TimeSpan ChallengeLifetime = TimeSpan.FromSeconds(30);
    internal static readonly TimeSpan OwnerApprovalTimeout = TimeSpan.FromSeconds(60);
    private static readonly TimeSpan PermitLifetime = TimeSpan.FromSeconds(45);
    private static readonly TimeSpan PasswordWindow = TimeSpan.FromMinutes(1);
    private const int MaxPending = 32;
    private const int MaxDevices = 128;
    private const int AttemptsPerWindow = 12;
    private const int InvitationBytes = 32;
    internal const int PasswordIterations = 600_000;

    private readonly object _gate = new();
    private readonly string _hostKey;
    private readonly TimeProvider _clock;
    private readonly DeviceAccessStore _store;
    private readonly Dictionary<Guid, Challenge> _challenges = [];
    private readonly Dictionary<string, Permit> _permits = new(StringComparer.Ordinal);
    private readonly Queue<long> _failedPasswords = new();
    private readonly Queue<long> _failedLocalPasswords = new();
    private DeviceAccessState _state;
    private byte[]? _invitationHash;
    private DateTimeOffset _invitationExpiry;

    public DeviceAccessAuthority(string hostKey, string stateFile, TimeProvider? clock = null)
    {
        if (!DeviceProof.IsFingerprint(hostKey)) throw new ArgumentException("Invalid host public key fingerprint.", nameof(hostKey));
        _hostKey = hostKey;
        _clock = clock ?? TimeProvider.System;
        _store = new DeviceAccessStore(stateFile);
        _state = _store.Load(hostKey);
    }

    public bool HasPassword { get { lock (_gate) return _state.Password is not null; } }
    public bool PublicEnabled { get { lock (_gate) return _state.PublicEnabled; } }
    public bool HasPublicRecoveryCode { get { lock (_gate) return _state.PublicRecoveryHash is not null; } }
    public bool MatchesConfiguredPassword(string password) { lock (_gate) return CheckPassword(password); }

    public LocalPasswordCheckStatus CheckConfiguredPasswordRateLimited(string? password)
    {
        byte[] salt;
        byte[] expectedHash;
        lock (_gate)
        {
            var now = _clock.GetTimestamp();
            PurgeExpired(now);
            if (_state.Password is not { } stored) return LocalPasswordCheckStatus.NotConfigured;
            if (_failedLocalPasswords.Count >= AttemptsPerWindow) return LocalPasswordCheckStatus.RateLimited;
            salt = stored.Salt;
            expectedHash = stored.Hash;
        }
        if (password is null || !ValidPassword(password))
        {
            RecordLocalPasswordFailure();
            return LocalPasswordCheckStatus.Rejected;
        }
        var hash = DerivePassword(password, salt);
        bool matched;
        try { matched = CryptographicOperations.FixedTimeEquals(hash, expectedHash); }
        finally { CryptographicOperations.ZeroMemory(hash); }
        if (matched)
        {
            lock (_gate) _failedLocalPasswords.Clear();
            return LocalPasswordCheckStatus.Matched;
        }
        RecordLocalPasswordFailure();
        return LocalPasswordCheckStatus.Rejected;
    }

    private void RecordLocalPasswordFailure()
    {
        lock (_gate)
        {
            var now = _clock.GetTimestamp();
            PurgeExpired(now);
            _failedLocalPasswords.Enqueue(now);
        }
    }

    public void SetPassword(string password)
    {
        if (!ValidPassword(password)) throw new ArgumentException("Use 8 to 128 characters for the connection password.", nameof(password));
        var salt = RandomNumberGenerator.GetBytes(16);
        var hash = DerivePassword(password, salt);
        lock (_gate)
        {
            Commit(_state with { Password = new(salt, hash) });
            _challenges.Clear();
            _permits.Clear();
            _failedPasswords.Clear();
            _failedLocalPasswords.Clear();
        }
    }

    public void SetInvitation(ReadOnlySpan<byte> secret, DateTimeOffset expiry)
    {
        if (secret.Length != InvitationBytes) throw new ArgumentException("Invalid invitation secret.", nameof(secret));
        lock (_gate)
        {
            _invitationHash = SHA256.HashData(secret);
            _invitationExpiry = expiry;
        }
    }

    public void CloseInvitation()
    {
        lock (_gate) _invitationHash = null;
    }

    public void SetPublicEnabled(bool enabled)
    {
        lock (_gate)
        {
            if (_state.PublicEnabled != enabled) Commit(_state with { PublicEnabled = enabled });
            if (enabled) return;
            foreach (var pair in _challenges.Where(item => item.Value.Channel.IsPublic).ToArray())
                _challenges.Remove(pair.Key);
            foreach (var pair in _permits.Where(item => item.Value.IsPublic).ToArray())
                _permits.Remove(pair.Key);
        }
    }

    public string PreparePublicRecoveryCode()
    {
        var token = RandomNumberGenerator.GetBytes(16);
        lock (_gate) Commit(_state with { PublicRecoveryHash = SHA256.HashData(token) });
        return Convert.ToHexString(token);
    }

    public void RevokePublicRecoveryCode()
    {
        lock (_gate)
            if (_state.PublicRecoveryHash is not null) Commit(_state with { PublicRecoveryHash = null });
    }

    public bool EnablePublicWithRecoveryCode(string input)
    {
        var code = input.Trim();
        if (code.Length != 32 || !code.All(Uri.IsHexDigit)) return false;
        var hash = SHA256.HashData(Convert.FromHexString(code));
        lock (_gate)
        {
            if (_state.PublicEnabled || _state.PublicRecoveryHash is not { } expected ||
                !CryptographicOperations.FixedTimeEquals(hash, expected)) return false;
            Commit(_state with { PublicEnabled = true, PublicRecoveryHash = null });
            return true;
        }
    }

    public ConnectedDevice[] GetDevices()
    {
        lock (_gate) return _state.Devices.OrderByDescending(device => device.LastConnected).ToArray();
    }

    /// <summary>The local owner authentication flow calls this after verifying user presence.</summary>
    public bool SetTrustFromLocalOwner(string keyFingerprint, bool trusted)
    {
        lock (_gate)
        {
            var device = FindDevice(keyFingerprint);
            if (device is null) return false;
            if (device.Trusted == trusted) return true;
            SaveDevice(device with { Trusted = trusted });
            RevokePermits(keyFingerprint);
            return true;
        }
    }

    public bool RemoveDeviceFromLocalOwner(string keyFingerprint)
    {
        lock (_gate)
        {
            if (FindDevice(keyFingerprint) is null) return false;
            Commit(_state with { Devices = _state.Devices.Where(device => device.KeyFingerprint != keyFingerprint).ToArray() });
            RevokePermits(keyFingerprint);
            // A proof issued earlier could otherwise register the removed key again.
            _challenges.Clear();
            return true;
        }
    }

    public string? IssueChallenge(DeviceAccessChannel channel, bool allowAttended = false)
    {
        if (channel.ConnectionId == Guid.Empty || channel.RouteId == Guid.Empty ||
            !DeviceProof.IsFingerprint(channel.StreamCertificate)) return null;

        lock (_gate)
        {
            if ((_state.Password is null && !allowAttended) || (channel.IsPublic && !_state.PublicEnabled)) return null;
            var now = _clock.GetTimestamp();
            PurgeExpired(now);
            if (!_challenges.ContainsKey(channel.ConnectionId) && _challenges.Count >= MaxPending) return null;
            var nonce = RandomToken();
            _challenges[channel.ConnectionId] = new(channel, nonce, now, ChallengeLifetime);
            return nonce;
        }
    }

    public void EndChallenge(Guid connectionId)
    {
        lock (_gate) _challenges.Remove(connectionId);
    }

    public DeviceAccessResult Authorize(DeviceAccessChannel channel, byte[] key, byte[] signature,
        string? name, string? password, byte[]? invitation, bool directAddress = false)
        => Authorize(channel, key, signature, name, password, invitation, directAddress, deferEnrollment: false);

    internal DeviceAccessResult Authorize(DeviceAccessChannel channel, byte[] key, byte[] signature,
        string? name, string? password, byte[]? invitation, bool directAddress, bool deferEnrollment)
        => AuthorizeCore(channel, key, signature, name, password, invitation, directAddress, false, OwnerDecision.Decline, deferEnrollment);

    internal async Task<DeviceAccessResult> RequestApprovalAsync(DeviceAccessChannel channel, byte[] key, byte[] signature,
        string? name, byte[]? invitation, bool directAddress, Func<string, string, CancellationToken, Task<OwnerDecision>> confirm,
        CancellationToken token, bool deferEnrollment)
    {
        try
        {
            var check = AuthorizeCore(channel, key, signature, name, null, invitation, directAddress, true, OwnerDecision.Decline, deferEnrollment);
            if (check.Status != DeviceAccessStatus.PasswordRequired) return check;
            var decision = await confirm(DeviceName(name), DeviceProof.Fingerprint(key), token).ConfigureAwait(false);
            token.ThrowIfCancellationRequested();
            if (decision is not (OwnerDecision.AllowOnce or OwnerDecision.TrustDevice))
                return new(DeviceAccessStatus.Declined);
            return AuthorizeCore(channel, key, signature, name, null, invitation, directAddress, false, decision, deferEnrollment);
        }
        finally { EndChallenge(channel.ConnectionId); }
    }

    private DeviceAccessResult AuthorizeCore(DeviceAccessChannel channel, byte[] key, byte[] signature,
        string? name, string? password, byte[]? invitation, bool directAddress, bool awaitingOwner, OwnerDecision decision,
        bool deferEnrollment)
    {
        lock (_gate)
        {
            var now = _clock.GetTimestamp();
            PurgeExpired(now);
            if (channel.IsPublic && !_state.PublicEnabled) return new(DeviceAccessStatus.RouteDisabled);
            if (!_challenges.TryGetValue(channel.ConnectionId, out var challenge) || challenge.Channel != channel)
                return new(DeviceAccessStatus.ProofRejected);
            if (!awaitingOwner) _challenges.Remove(channel.ConnectionId);
            var transcript = DeviceProof.Transcript(_hostKey, challenge.Nonce, channel.StreamCertificate);
            if (!DeviceProof.Verify(key, signature, transcript)) return new(DeviceAccessStatus.ProofRejected);

            var keyFingerprint = DeviceProof.Fingerprint(key);
            var device = FindDevice(keyFingerprint);
            var ownerByCert = _state.Devices.FirstOrDefault(item => item.StreamCertificate == channel.StreamCertificate);
            var keyCertMismatch = device is not null && device.StreamCertificate != channel.StreamCertificate;
            var certTakenByOtherKey = device is null && ownerByCert is not null;

            // Same key with a rotated TLS certificate stays blocked on silent passwordless connects,
            // and rebinds only after password verification or explicit owner approval.
            // A different key claiming an enrolled TLS certificate always requires explicit owner approval.
            if (keyCertMismatch && password is null && !awaitingOwner && decision == OwnerDecision.Decline)
                return new(DeviceAccessStatus.ProofRejected);
            if (certTakenByOtherKey && !awaitingOwner && decision == OwnerDecision.Decline)
                return new(DeviceAccessStatus.ProofRejected);

            if (device is null && ownerByCert is null && !(!channel.IsPublic && directAddress && invitation is null) && !ValidInvitation(invitation)) return new(DeviceAccessStatus.InviteRequired);
            var pending = _permits.Values.Where(permit => permit.PendingDevice is not null).ToArray();
            if (pending.Any(permit => permit.KeyFingerprint == keyFingerprint || permit.StreamCertificate == channel.StreamCertificate))
                return new(DeviceAccessStatus.Unavailable);
            if (device is null && ownerByCert is null && _state.Devices.Length + pending.Count(permit => permit.IsNewDevice) >= MaxDevices)
                return new(DeviceAccessStatus.DeviceLimit);
            var effectiveTrusted = device is not null && !keyCertMismatch && !certTakenByOtherKey && device.Trusted;
            if (!effectiveTrusted && decision == OwnerDecision.Decline)
            {
                if (password is null)
                {
                    if (awaitingOwner)
                        _challenges[channel.ConnectionId] = challenge with { Issued = _clock.GetTimestamp(), Lifetime = OwnerApprovalTimeout };
                    return new(DeviceAccessStatus.PasswordRequired);
                }
                if (_failedPasswords.Count >= AttemptsPerWindow) return new(DeviceAccessStatus.RateLimited);
                if (!CheckPassword(password))
                {
                    _failedPasswords.Enqueue(now);
                    return new(DeviceAccessStatus.PasswordRejected);
                }
            }

            if (_permits.Count >= MaxPending) return new(DeviceAccessStatus.RateLimited);
            var connected = new ConnectedDevice(keyFingerprint, channel.StreamCertificate,
                device?.Name ?? ownerByCert?.Name ?? DeviceName(name), default, effectiveTrusted);
            var trusted = connected.Trusted || decision == OwnerDecision.TrustDevice;
            var updated = connected with { LastConnected = _clock.GetUtcNow(), Trusted = trusted };
            if (!deferEnrollment) SaveDevice(updated);
            var permit = RandomToken();
            _permits.Add(permit, new(keyFingerprint, channel.StreamCertificate, channel.RouteId, channel.IsPublic, now,
                PendingDevice: deferEnrollment ? updated : null, IsNewDevice: deferEnrollment && device is null && ownerByCert is null));
            return new(DeviceAccessStatus.Authorized, permit, trusted ? "trusted" : decision == OwnerDecision.AllowOnce ? "once" : "password")
            {
                PreviousStreamCertificate = keyCertMismatch ? device!.StreamCertificate : null
            };
        }
    }

    internal bool CanEnroll(string token)
    {
        lock (_gate)
        {
            PurgeExpired(_clock.GetTimestamp());
            return _permits.TryGetValue(token, out var permit) && permit.PendingDevice is not null;
        }
    }

    internal bool PersistEnrollment(string token, out ConnectedDevice[] previous)
    {
        lock (_gate)
        {
            previous = [];
            if (!CanEnroll(token) || _permits[token].PendingDevice is not { } device) return false;
            previous = _state.Devices.Where(row => row.KeyFingerprint == device.KeyFingerprint ||
                row.StreamCertificate == device.StreamCertificate).ToArray();
            SaveDevice(device);
            _permits[token] = _permits[token] with { IsNewDevice = false };
            return true;
        }
    }

    internal void UndoEnrollment(ConnectedDevice device, ConnectedDevice[] previous)
    {
        lock (_gate)
        {
            if (FindDevice(device.KeyFingerprint) != device) return;
            Commit(_state with { Devices = [.. _state.Devices.Where(row => row != device), .. previous] });
        }
    }

    internal ConnectedDevice? PendingEnrollment(string token)
    {
        lock (_gate) return CanEnroll(token) ? _permits[token].PendingDevice : null;
    }

    internal bool CompleteEnrollment(string token)
    {
        lock (_gate)
        {
            if (!CanEnroll(token) || _permits[token].PendingDevice is not { } device ||
                FindDevice(device.KeyFingerprint) != device) return false;
            _permits[token] = _permits[token] with
            {
                PendingDevice = null,
                IsNewDevice = false,
                Issued = _clock.GetTimestamp()
            };
            return true;
        }
    }

    internal void DiscardEnrollment(string token)
    {
        lock (_gate)
        {
            if (_permits.TryGetValue(token, out var permit) && permit.PendingDevice is not null)
                _permits.Remove(token);
        }
    }

    public bool ConsumeLaunchPermit(string? token, string streamCertificate, Guid routeId)
        => CheckLaunchPermit(token, streamCertificate, routeId, null);

    public bool BeginLaunchPreparation(string? token, string streamCertificate, Guid routeId, string requestId)
        => !string.IsNullOrEmpty(requestId) && CheckLaunchPermit(token, streamCertificate, routeId, requestId);

    private bool CheckLaunchPermit(string? token, string streamCertificate, Guid routeId, string? requestId)
    {
        if (!DeviceProof.IsFingerprint(token)) return false;
        lock (_gate)
        {
            PurgeExpired(_clock.GetTimestamp());
            if (!_permits.TryGetValue(token!, out var permit) ||
                permit.PendingDevice is not null ||
                permit.StreamCertificate != streamCertificate || permit.RouteId != routeId ||
                (permit.IsPublic && !_state.PublicEnabled)) return false;

            if (requestId is null)
                _permits.Remove(token!);
            else if (permit.RequestId is null)
                _permits[token!] = permit with { RequestId = requestId };
            else if (permit.RequestId != requestId)
                return false;
            return true;
        }
    }

    private bool ValidInvitation(byte[]? invitation) => invitation is { Length: InvitationBytes } &&
        _invitationHash is not null && _clock.GetUtcNow() < _invitationExpiry &&
        CryptographicOperations.FixedTimeEquals(SHA256.HashData(invitation), _invitationHash);

    private bool CheckPassword(string password)
    {
        if (_state.Password is not { } stored || !ValidPassword(password)) return false;
        var hash = DerivePassword(password, stored.Salt);
        try { return CryptographicOperations.FixedTimeEquals(hash, stored.Hash); }
        finally { CryptographicOperations.ZeroMemory(hash); }
    }

    private void PurgeExpired(long now)
    {
        foreach (var pair in _challenges.Where(item => _clock.GetElapsedTime(item.Value.Issued, now) >= item.Value.Lifetime).ToArray())
            _challenges.Remove(pair.Key);
        foreach (var pair in _permits.Where(item => _clock.GetElapsedTime(item.Value.Issued, now) >= PermitLifetime).ToArray())
            _permits.Remove(pair.Key);
        while (_failedPasswords.TryPeek(out var oldest) && _clock.GetElapsedTime(oldest, now) >= PasswordWindow)
            _failedPasswords.Dequeue();
        while (_failedLocalPasswords.TryPeek(out var localOldest) && _clock.GetElapsedTime(localOldest, now) >= PasswordWindow)
            _failedLocalPasswords.Dequeue();
    }

    private ConnectedDevice? FindDevice(string key) => _state.Devices.FirstOrDefault(device => device.KeyFingerprint == key);

    private void SaveDevice(ConnectedDevice replacement)
    {
        foreach (var pair in _permits.Where(item =>
            (item.Value.KeyFingerprint == replacement.KeyFingerprint || item.Value.StreamCertificate == replacement.StreamCertificate) &&
            item.Value.PendingDevice is null).ToArray())
        {
            _permits.Remove(pair.Key);
        }
        Commit(_state with
        {
            Devices = [.. _state.Devices.Where(device =>
                device.KeyFingerprint != replacement.KeyFingerprint &&
                device.StreamCertificate != replacement.StreamCertificate), replacement]
        });
    }

    private void Commit(DeviceAccessState state)
    {
        _store.Save(state);
        _state = state;
    }

    private void RevokePermits(string key)
    {
        foreach (var pair in _permits.Where(item => item.Value.KeyFingerprint == key).ToArray())
            _permits.Remove(pair.Key);
    }

    private static string DeviceName(string? name)
    {
        var trimmed = name?.Trim();
        return trimmed is { Length: > 0 and <= 80 } && !trimmed.Any(char.IsControl) ? trimmed : "PiuLink";
    }

    public static bool ValidPassword(string? password) =>
        password is { Length: >= 8 and <= 128 } && !password.All(char.IsWhiteSpace) && !password.Any(char.IsControl);

    private static byte[] DerivePassword(string password, byte[] salt)
    {
        var text = Encoding.UTF8.GetBytes(password);
        try { return Rfc2898DeriveBytes.Pbkdf2(text, salt, PasswordIterations, HashAlgorithmName.SHA256, 32); }
        finally { CryptographicOperations.ZeroMemory(text); }
    }

    private static string RandomToken() => Convert.ToHexString(RandomNumberGenerator.GetBytes(32));

    private sealed record Challenge(DeviceAccessChannel Channel, string Nonce, long Issued, TimeSpan Lifetime);
    private sealed record Permit(string KeyFingerprint, string StreamCertificate, Guid RouteId, bool IsPublic, long Issued,
        string? RequestId = null, ConnectedDevice? PendingDevice = null, bool IsNewDevice = false);
}
