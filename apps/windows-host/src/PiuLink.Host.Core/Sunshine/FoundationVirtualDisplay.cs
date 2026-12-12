using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

namespace PiuLink.Host.Core.Sunshine;

/// <summary>Read-only ZakoVDD control-interface probe, using Foundation Sunshine's documented VDD ABI.</summary>
public static class FoundationVirtualDisplay
{
    public enum ControlStatus { Absent, Unreachable, AccessDenied, Ready }

    private static readonly Guid ControlInterface = new("da9f8c2b-7e4f-49a1-9d4e-6f2b0e1a0c4d");
    private const uint Ping = (0x22u << 16) | (1u << 14) | (0x801u << 2);

    public static bool IsMonitor(string? name) =>
        string.Equals(name?.Trim(), "Zako HDR", StringComparison.OrdinalIgnoreCase);

    public static ControlStatus Probe()
    {
        if (CM_Get_Device_Interface_List_SizeW(out var size, in ControlInterface, null, 0) != 0)
            return ControlStatus.Unreachable;
        if (size <= 1) return ControlStatus.Absent;
        if (size > 32768) return ControlStatus.Unreachable;
        var paths = new char[size];
        if (CM_Get_Device_Interface_ListW(in ControlInterface, null, paths, size, 0) != 0)
            return ControlStatus.Unreachable;
        var failure = ControlStatus.Unreachable;
        foreach (var path in new string(paths).Split('\0', StringSplitOptions.RemoveEmptyEntries))
        {
            using var handle = CreateFileW(path, 0x80000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
            if (!handle.IsInvalid && DeviceIoControl(handle, Ping, IntPtr.Zero, 0, IntPtr.Zero, 0, out _, IntPtr.Zero))
                return ControlStatus.Ready;
            if (Marshal.GetLastWin32Error() == 5) failure = ControlStatus.AccessDenied;
        }
        return failure;
    }

    [DllImport("cfgmgr32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern uint CM_Get_Device_Interface_List_SizeW(out uint length, in Guid type, string? instance, uint flags);
    [DllImport("cfgmgr32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern uint CM_Get_Device_Interface_ListW(in Guid type, string? instance, [Out] char[] buffer, uint length, uint flags);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    private static extern SafeFileHandle CreateFileW(string path, uint access, uint sharing, IntPtr security, uint creation, uint flags, IntPtr template);
    [DllImport("kernel32.dll", ExactSpelling = true, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool DeviceIoControl(SafeFileHandle handle, uint control, IntPtr input, uint inputSize,
        IntPtr output, uint outputSize, out uint returned, IntPtr overlapped);
}
