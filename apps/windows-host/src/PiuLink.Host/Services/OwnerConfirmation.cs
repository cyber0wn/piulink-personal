using System.Runtime.InteropServices;

namespace PiuLink.Host.Services;

internal enum OwnerConfirmationMode { Password, LocalClick }

internal static class OwnerConfirmation
{
    internal static OwnerConfirmationMode ForPasswordState(bool hasPassword) =>
        hasPassword ? OwnerConfirmationMode.Password : OwnerConfirmationMode.LocalClick;

    [StructLayout(LayoutKind.Sequential)]
    private struct InputSource { public uint DeviceType; public uint Origin; }

    [DllImport("user32.dll", ExactSpelling = true)]
    private static extern bool GetCurrentInputMessageSource(out InputSource source);

    // Evaluate synchronously inside the affirmative button's input handler.
    // IMO_HARDWARE with a keyboard, mouse, touch or pen. An automation Invoke has no such input.
    internal static bool IsConsoleClick() =>
        !System.Windows.Forms.SystemInformation.TerminalServerSession &&
        GetCurrentInputMessageSource(out var source) && source.Origin == 1 && source.DeviceType is 1 or 2 or 4 or 8;
}
