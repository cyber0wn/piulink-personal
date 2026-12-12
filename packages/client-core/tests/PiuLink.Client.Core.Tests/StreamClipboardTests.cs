using PiuLink.Client.Core.Networking;
using Snapshot = PiuLink.Client.Core.Networking.HostCompanionClient.ClipboardSnapshot;

internal static class StreamClipboardTests
{
    private sealed class Clipboard(uint sequence, string? text)
    {
        public uint Sequence { get; private set; } = sequence;
        public string? Text { get; private set; } = text;
        public bool Busy { get; set; }

        public void Copy(string? value) { Text = value; Sequence++; }

        public Snapshot? Exchange(uint? seen, string? incoming)
        {
            if (Busy) return null;
            if (seen == Sequence && incoming is not null)
            {
                Copy(incoming);
                return new(Sequence, null, true);
            }
            return new(Sequence, seen.HasValue && seen != Sequence ? Text : null, false);
        }
    }

    public static async Task Run()
    {
        var local = new Clipboard(11, "old local text");
        var remote = new Clipboard(22, "old remote text");
        var state = new StreamClipboardSync(local.Sequence);

        Task Poll(Action? whileWaiting = null) => state.PollAsync(local.Sequence, (seq, text) => local.Exchange(seq, text),
            (seq, text, _) => {
                var response = remote.Exchange(seq, text);
                whileWaiting?.Invoke();
                return Task.FromResult(response);
            }, CancellationToken.None);

        await Poll();
        Require(local.Text == "old local text" && remote.Text == "old remote text", "Existing clipboards changed on connect");
        local.Copy("local 中文 👋\r\nsecond line");
        await Poll();
        Require(remote.Text == local.Text, "Local copy did not reach remote");
        remote.Copy("remote → local");
        local.Busy = true;
        await Poll();
        local.Busy = false;
        await Poll();
        Require(local.Text == "remote → local", "Clipboard lock discarded the remote copy");
        var synced = (local.Sequence, remote.Sequence);
        await Poll();
        Require(synced == (local.Sequence, remote.Sequence), "A remote copy echoed back");

        remote.Copy("an intervening remote copy");
        await Poll(() => local.Copy("new local copy"));
        Require(local.Text == "new local copy", "An in-flight reply overwrote a newer local copy");
        await Poll();
        Require(remote.Text == "new local copy", "The newer local copy was lost");

        remote.Copy("simultaneous remote copy");
        local.Copy("simultaneous local copy");
        await Poll();
        Require(remote.Text == "simultaneous remote copy" && local.Text == "simultaneous local copy", "A stale write was applied");
        await Poll();
        Require(remote.Text == local.Text, "A conflicted local copy was not retried");
        local.Copy(null);
        var previous = remote.Sequence;
        await Poll();
        Require(previous == remote.Sequence, "A non-text copy modified the remote system clipboard");
        remote.Copy("simultaneous remote text");
        local.Copy(null);
        await Poll();
        Require(local.Text is null, "Remote text replaced a concurrent non-text copy");

        var mac = new StreamClipboardSync(local.Sequence, remote.Sequence);
        Task<Snapshot?> ReadLocal(uint seq, string? text, CancellationToken _) => Task.FromResult(local.Exchange(seq, text));
        Task<Snapshot?> ReadRemote(uint? seq, string? text, CancellationToken _) => Task.FromResult(remote.Exchange(seq, text));
        remote.Copy("mac remote copy");
        await mac.PollAsync(ReadLocal, ReadRemote, CancellationToken.None);
        Require(local.Text == remote.Text, "Asynchronous Mac exchange did not apply the remote copy");
        var remoteSequence = remote.Sequence;
        await mac.PollAsync(ReadLocal, ReadRemote, CancellationToken.None);
        Require(remoteSequence == remote.Sequence, "Asynchronous Mac exchange echoed a remote copy");

        using var closed = new CancellationTokenSource();
        remote.Copy("copy after session closes");
        try
        {
            await mac.PollAsync(ReadLocal, (seq, text, _) =>
            {
                closed.Cancel();
                return ReadRemote(seq, text, closed.Token);
            }, closed.Token);
            throw new Exception("The clipboard exchange ignored stream cancellation");
        }
        catch (OperationCanceledException) when (closed.IsCancellationRequested) { }
        Require(local.Text == "mac remote copy", "A reply changed the Mac clipboard after cancellation");
    }

    private static void Require(bool condition, string message)
    {
        if (!condition) throw new Exception(message);
    }
}
