using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Windows;
using System.Windows.Interop;

namespace PiuLink.Desktop;

internal enum CopyResult { Copied, Unavailable, Canceled }

internal static class DesktopClipboard
{
    internal const int MaximumStreamTextLength = 32 * 1024;
    private const uint UnicodeText = 13;
    private static long latestRequest;
    internal static uint Sequence => GetClipboardSequenceNumber();
    internal sealed record Snapshot(uint Sequence, string? Text, bool Applied);

    // Keep the sequence check and the conditional write inside the same native
    // clipboard lock. An intervening local copy always survives a stale reply.
    internal static Snapshot? Exchange(IntPtr owner, uint? knownSequence, string? incomingText)
    {
        if (owner == IntPtr.Zero || !OpenClipboard(owner)) return null;
        try
        {
            var sequence = Sequence;
            if (knownSequence == sequence && incomingText is not null)
                return WriteText(incomingText) ? new(Sequence, null, true) : null;
            var text = knownSequence is not null && knownSequence != sequence ? ReadStreamText() : null;
            return new(Sequence, text, false);
        }
        finally { CloseClipboard(); }
    }

    // All callers run on the WPF dispatcher. Release it between attempts so another click,
    // closing the window, or disabling an invitation can supersede a pending write.
    internal static async Task<CopyResult> CopyAsync(Window owner, string text, CancellationToken token = default)
    {
        owner.Dispatcher.VerifyAccess();
        var request = ++latestRequest;
        var hwnd = new WindowInteropHelper(owner).Handle;
        var elapsed = Stopwatch.StartNew();
        while (!token.IsCancellationRequested && request == latestRequest && owner.IsVisible && hwnd != IntPtr.Zero)
        {
            if (OpenClipboard(hwnd))
            {
                try { return WriteText(text) ? CopyResult.Copied : CopyResult.Unavailable; }
                finally { CloseClipboard(); }
            }
            if (elapsed.ElapsedMilliseconds >= 2000) return CopyResult.Unavailable;
            await Task.Delay(60);
        }
        return CopyResult.Canceled;
    }

    private static bool WriteText(string text)
    {
        const uint movable = 0x0002;
        var memory = GlobalAlloc(movable, ((nuint)text.Length + 1) * sizeof(char));
        if (memory == IntPtr.Zero) return false;
        try
        {
            var pointer = GlobalLock(memory);
            if (pointer == IntPtr.Zero) return false;
            try
            {
                Marshal.Copy(text.ToCharArray(), 0, pointer, text.Length);
                Marshal.WriteInt16(pointer, checked(text.Length * sizeof(char)), 0);
            }
            finally { GlobalUnlock(memory); }

            if (!EmptyClipboard() || SetClipboardData(UnicodeText, memory) == IntPtr.Zero) return false;
            memory = IntPtr.Zero; // Windows now owns the Unicode text, including after Host exit.
            return true;
        }
        finally { if (memory != IntPtr.Zero) GlobalFree(memory); }
    }

    private static string? ReadStreamText()
    {
        var memory = GetClipboardData(UnicodeText);
        if (memory == IntPtr.Zero) return null;
        var chars = (int)Math.Min(GlobalSize(memory) / sizeof(char), (nuint)MaximumStreamTextLength + 1);
        if (chars == 0) return null;
        var pointer = GlobalLock(memory);
        if (pointer == IntPtr.Zero) return null;
        try
        {
            var text = Marshal.PtrToStringUni(pointer, chars);
            int end = text.IndexOf('\0');
            return end >= 0 ? text[..end] : null;
        }
        finally { GlobalUnlock(memory); }
    }

    [DllImport("user32.dll")] private static extern bool OpenClipboard(IntPtr owner);
    [DllImport("user32.dll")] private static extern bool CloseClipboard();
    [DllImport("user32.dll")] private static extern bool EmptyClipboard();
    [DllImport("user32.dll")] private static extern uint GetClipboardSequenceNumber();
    [DllImport("user32.dll")] private static extern IntPtr GetClipboardData(uint format);
    [DllImport("user32.dll")] private static extern IntPtr SetClipboardData(uint format, IntPtr memory);
    [DllImport("kernel32.dll")] private static extern IntPtr GlobalAlloc(uint flags, nuint bytes);
    [DllImport("kernel32.dll")] private static extern IntPtr GlobalLock(IntPtr memory);
    [DllImport("kernel32.dll")] private static extern bool GlobalUnlock(IntPtr memory);
    [DllImport("kernel32.dll")] private static extern IntPtr GlobalFree(IntPtr memory);
    [DllImport("kernel32.dll")] private static extern nuint GlobalSize(IntPtr memory);
}
