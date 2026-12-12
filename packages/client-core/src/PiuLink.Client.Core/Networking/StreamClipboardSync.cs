using Snapshot = PiuLink.Client.Core.Networking.HostCompanionClient.ClipboardSnapshot;

namespace PiuLink.Client.Core.Networking;

public sealed class StreamClipboardSync(uint localSequence, uint? initialRemoteSequence)
{
    private uint? remoteSequence = initialRemoteSequence;

    public StreamClipboardSync(uint localSequence) : this(localSequence, null) { }

    // The caller runs one exchange at a time and supplies the platform's clipboard access.
    public Task PollAsync(uint currentLocalSequence, Func<uint, string?, Snapshot?> localClipboard,
        Func<uint?, string?, CancellationToken, Task<Snapshot?>> remoteClipboard, CancellationToken token) =>
        PollAsync(currentLocalSequence, (sequence, text, _) => Task.FromResult(localClipboard(sequence, text)),
            remoteClipboard, token);

    public Task PollAsync(uint currentLocalSequence, Func<uint, string?, CancellationToken, Task<Snapshot?>> localClipboard,
        Func<uint?, string?, CancellationToken, Task<Snapshot?>> remoteClipboard, CancellationToken token) =>
        PollAsync((sequence, text, ct) => text is null && currentLocalSequence == sequence
            ? Task.FromResult<Snapshot?>(new Snapshot(sequence, null, false))
            : localClipboard(sequence, text, ct), remoteClipboard, token);

    public async Task PollAsync(Func<uint, string?, CancellationToken, Task<Snapshot?>> localClipboard,
        Func<uint?, string?, CancellationToken, Task<Snapshot?>> remoteClipboard, CancellationToken token)
    {
        Snapshot? pending = null;
        bool localNonTextCopy = false;
        token.ThrowIfCancellationRequested();
        if (remoteSequence.HasValue)
        {
            pending = await localClipboard(localSequence, null, token);
            if (pending is null) return;
            if (pending.Text is null && pending.Sequence != localSequence)
            {
                localSequence = pending.Sequence;
                localNonTextCopy = true;
            }
        }

        token.ThrowIfCancellationRequested();
        var reply = await remoteClipboard(remoteSequence, pending?.Text, token);
        token.ThrowIfCancellationRequested();
        if (reply is null) return;

        if (pending is { Text: not null })
        {
            // If both users copy at once, retry our copy against the new remote
            // revision. Never replace an unacknowledged local copy with it.
            if (reply.Applied) localSequence = pending.Sequence;
        }
        else if (!localNonTextCopy && remoteSequence.HasValue && reply.Sequence != remoteSequence && reply.Text is { } text)
        {
            var applied = await localClipboard(localSequence, text, token);
            if (applied is null) return;
            if (applied.Applied) localSequence = applied.Sequence;
        }
        remoteSequence = reply.Sequence;
    }
}
