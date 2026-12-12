namespace PiuLink.Client.Core.Streaming;

// Received video bytes measure content demand. The Rust streaming engine
// owns all bitrate decisions.
public sealed class VideoThroughputHistory
{
    private readonly Queue<(long TimeMs, int Kbps)> _throughput = new();
    public int HistoricalThroughputKbps
    {
        get
        {
            if (_throughput.Count == 0) return 0;
            var ordered = _throughput.Select(sample => sample.Kbps).OrderBy(value => value).ToArray();
            return ordered[(ordered.Length - 1) / 4];
        }
    }

    public void Observe(PiuLinkEngineTelemetry sample, long nowMs)
    {
        while (_throughput.Count > 0 && nowMs - _throughput.Peek().TimeMs >= 60000)
            _throughput.Dequeue();
        var receivedKbps = (int)Math.Round(sample.ReceivedMbps * 1000);
        if (receivedKbps > 0) _throughput.Enqueue((nowMs, receivedKbps));
    }
}
