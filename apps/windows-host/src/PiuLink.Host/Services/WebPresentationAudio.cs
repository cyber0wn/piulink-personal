using System.Buffers.Binary;
using NAudio.Codecs;
using NAudio.CoreAudioApi;
using NAudio.Wave;

namespace PiuLink.Host.Services;

internal sealed class WebPresentationAudio : IDisposable
{
    private const int FrameSamples = 160;
    private readonly BufferedWaveProvider _playback = new(new WaveFormat(8000, 16, 1))
    {
        BufferDuration = TimeSpan.FromMilliseconds(160),
        DiscardOnBufferOverflow = true
    };
    private readonly WasapiOut _speaker = new(AudioClientShareMode.Shared, 40);
    private readonly WasapiCapture _microphone;
    private readonly byte[] _frame = new byte[FrameSamples];
    private int _captured;
    private volatile bool _disposed;

    internal WebPresentationAudio(Action<string> send, Action<WebPresentationAudio> stopped)
    {
        try
        {
            _microphone = new WasapiCapture { WaveFormat = _playback.WaveFormat };
        }
        catch { _speaker.Dispose(); throw; }

        try
        {
            _microphone.DataAvailable += (_, args) =>
            {
                for (int offset = 0; !_disposed && offset + 1 < args.BytesRecorded; offset += 2)
                {
                    _frame[_captured++] = MuLawEncoder.LinearToMuLawSample(
                        BinaryPrimitives.ReadInt16LittleEndian(args.Buffer.AsSpan(offset, 2)));
                    if (_captured != FrameSamples) continue;
                    _captured = 0;
                    send(Convert.ToBase64String(_frame));
                }
            };
            _microphone.RecordingStopped += (_, _) => { if (!_disposed) stopped(this); };
            _speaker.PlaybackStopped += (_, _) => { if (!_disposed) stopped(this); };
            _speaker.Init(_playback);
            _speaker.Play();
            _microphone.StartRecording();
        }
        catch { Dispose(); throw; }
    }

    internal void Play(string encoded)
    {
        if (encoded.Length is < 4 or > 640) return;
        Span<byte> audio = stackalloc byte[480];
        if (!Convert.TryFromBase64String(encoded, audio, out int count)) return;
        var samples = new byte[count * 2];
        for (int i = 0; i < count; i++)
            BinaryPrimitives.WriteInt16LittleEndian(samples.AsSpan(i * 2), MuLawDecoder.MuLawToLinearSample(audio[i]));
        _playback.AddSamples(samples, 0, samples.Length);
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        _microphone.Dispose();
        _speaker.Dispose();
    }
}
