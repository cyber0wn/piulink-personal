using System.Buffers.Binary;
using System.IO;
using System.Runtime.InteropServices;

namespace PiuLink.Host.Services;

internal sealed class UsbMicrophoneOutput : IMicrophoneOutput
{
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate uint Probe();
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate IntPtr OpenDevice(uint kind, uint slot);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int QueryDevice(IntPtr handle);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int WritePcm(IntPtr handle, [In] short[] samples, uint frames);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate void CloseDevice(IntPtr handle);
    private sealed record Api(Probe Probe, OpenDevice Open, QueryDevice Alive, QueryDevice Requested, WritePcm Pcm, CloseDevice Close);
    private static readonly Lazy<Api?> Native = new(Load);
    private readonly Api _api;
    private IntPtr _handle;
    private readonly object _gate = new();
    private short? _previous;
    private readonly short[] _samples = new short[RemoteMicrophoneOutput.FrameBytes / 2 * 3];
    public string RecordingDeviceName => "PiuLink USB Microphone";
    public string Backend => "usbip";
    public bool InUse { get { lock (_gate) return _handle != IntPtr.Zero && _api.Alive(_handle) == 1 && _api.Requested(_handle) == 1; } }
    internal static bool Available() => Native.Value is { } api && (api.Probe() & 1u) != 0;
    internal static bool HasRuntime => Native.Value is not null;

    private static Api? Load()
    {
        var path = Path.Combine(AppContext.BaseDirectory, "engine", "piulink_usb_devices.dll");
        if (!NativeLibrary.TryLoad(path, typeof(UsbMicrophoneOutput).Assembly,
                DllImportSearchPath.UseDllDirectoryForDependencies | DllImportSearchPath.System32, out var module)) return null;
        T Get<T>(string name) where T : Delegate =>
            Marshal.GetDelegateForFunctionPointer<T>(NativeLibrary.GetExport(module, name));
        try
        {
            return new(Get<Probe>("piulink_usb_probe"), Get<OpenDevice>("piulink_usb_open"),
                Get<QueryDevice>("piulink_usb_alive"), Get<QueryDevice>("piulink_usb_pcm_requested"),
                Get<WritePcm>("piulink_usb_pcm"), Get<CloseDevice>("piulink_usb_close"));
        }
        catch (EntryPointNotFoundException) { NativeLibrary.Free(module); return null; }
    }

    private UsbMicrophoneOutput(Api api, IntPtr handle) { _api = api; _handle = handle; }

    internal static IMicrophoneOutput Open()
    {
        if (Native.Value is not { } api || (api.Probe() & 1u) == 0)
            throw new IOException("USB/IP microphone transport is unavailable.");
        var handle = api.Open(1, 0);
        if (handle == IntPtr.Zero) throw new IOException("USB/IP microphone could not attach.");
        return new UsbMicrophoneOutput(api, handle);
    }

    // Preserve phase across 20 ms frames when converting 16 kHz mono PCM to UAC1's 48 kHz.
    internal static void Upsample(ReadOnlySpan<byte> source, Span<short> destination, ref short? previous)
    {
        if (source.IsEmpty || (source.Length & 1) != 0 || destination.Length != source.Length / 2 * 3)
            throw new ArgumentException("Expected signed 16-bit mono PCM and three output samples per input.");
        int index = 0;
        for (int offset = 0; offset < source.Length; offset += 2)
        {
            short current = BinaryPrimitives.ReadInt16LittleEndian(source[offset..]);
            short last = previous ?? current;
            destination[index++] = (short)((2 * last + current) / 3);
            destination[index++] = (short)((last + 2 * current) / 3);
            destination[index++] = current;
            previous = current;
        }
    }

    public void WriteFrame(byte[] frame)
    {
        lock (_gate)
        {
            if (_handle == IntPtr.Zero) throw new IOException("USB/IP microphone is closed.");
            Upsample(frame, _samples, ref _previous);
            if (_api.Pcm(_handle, _samples, (uint)_samples.Length) != 1)
                throw new IOException("USB/IP microphone stopped accepting audio.");
        }
    }

    public void Dispose()
    {
        lock (_gate)
        {
            if (_handle == IntPtr.Zero) return;
            _api.Close(_handle);
            _handle = IntPtr.Zero;
        }
    }
}
