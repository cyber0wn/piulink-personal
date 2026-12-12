using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32;

namespace PiuLink.Host.Services;

internal static class VirtualDisplaySetup
{
    internal const string InstanceId = @"ROOT\DISPLAY\PIULINK";
    private const string HardwareId = @"ROOT\MttVDD";
    internal const string Name = "PiuLink Virtual Display";
    private const string JournalRoot = @"SOFTWARE\ATIPiu Labs\PiuLink Host\Installer\VirtualDisplay";
    private const uint RegisterDevice = 0x19;
    private const uint RemoveDevice = 0x05;
    private const uint CompatibleDrivers = 2;
    private const uint DeviceStarted = 0x00000008; // DN_STARTED
    private const uint DeviceDisabled = 0x00000016; // CM_PROB_DISABLED
    private const uint DisableWithoutUi = 0x00000004; // CM_DISABLE_UI_NOT_OK
    private const uint DisablePersistently = 0x00000008; // CM_DISABLE_PERSIST
    private static readonly Guid DisplayClass = new("4d36e968-e325-11ce-bfc1-08002be10318");
    private static string Journal(Guid product) => JournalRoot + @"\" + product.ToString("N");

    internal static void Install(Guid product)
    {
        // Only the PiuLink-owned instance can be reconfigured by this install.
        var existing = new VirtualDisplayControlService().Inspect();
        if (existing.Installed)
        {
            if (!VirtualDisplayControlService.IsBundledAdapter() ||
                !string.Equals(existing.InstanceId, InstanceId, StringComparison.OrdinalIgnoreCase)) return;
            var xmlUpgraded = VirtualDisplayControlService.UpgradeVddSettingsXml();
            if (existing.StateKnown && !string.IsNullOrEmpty(existing.InstanceId) &&
                ((existing.ProblemCode is { } prob && prob != DeviceDisabled) || (existing.Enabled && xmlUpgraded)))
            {
                if (CM_Locate_DevNodeW(out var existingNode, existing.InstanceId, 0) == 0)
                {
                    _ = CM_Disable_DevNode(existingNode, DisableWithoutUi | DisablePersistently);
                    _ = WaitForDeviceState(existingNode, started: false);
                    _ = CM_Enable_DevNode(existingNode, 0);
                    _ = WaitForDeviceState(existingNode, started: true);
                }
            }
            return;
        }

        var inf = Path.Combine(AppContext.BaseDirectory, "drivers", "display", "MttVDD.inf");
        if (!File.Exists(inf)) throw new IOException("Bundled virtual display driver is missing.");
        if (inf.Length >= 260) throw new IOException("The virtual display driver path exceeds SetupAPI's limit.");

        SetupSetNonInteractiveMode(true);
        Check(SetupCopyOEMInfW(inf, null, 1, 0, IntPtr.Zero, 0, IntPtr.Zero, IntPtr.Zero));
        using var set = OpenDisplaySet();
        var device = NewDeviceInfo();
        Check(SetupDiCreateDeviceInfoW(set, InstanceId, in DisplayClass, Name, IntPtr.Zero, 0, ref device));
        SetProperty(set, ref device, 1, HardwareId + "\0\0"); // SPDRP_HARDWAREID
        SetProperty(set, ref device, 12, Name + "\0");          // SPDRP_FRIENDLYNAME

        // Journal before the first operation that makes the devnode persistent.
        using (var journal = Registry.LocalMachine.CreateSubKey(Journal(product)))
        {
            journal.SetValue("Instance", InstanceId);
            journal.SetValue("HardwareId", HardwareId);
            journal.Flush();
        }
        Check(SetupDiCallClassInstaller(RegisterDevice, set, ref device));

        // Select only the staged package for this devnode. A best-driver query
        // could select a different driver already in the machine's driver store.
        var parameters = new InstallParams { Size = Marshal.SizeOf<InstallParams>() };
        Check(SetupDiGetDeviceInstallParamsW(set, ref device, ref parameters));
        parameters.Flags |= 0x00810000; // DI_QUIETINSTALL | DI_ENUMSINGLEINF
        parameters.FlagsEx |= 0x00000800; // DI_FLAGSEX_ALLOWEXCLUDEDDRVS
        parameters.DriverPath = inf;
        Check(SetupDiSetDeviceInstallParamsW(set, ref device, ref parameters));
        Check(SetupDiBuildDriverInfoList(set, ref device, CompatibleDrivers));
        var driver = new DriverInfo { Size = Marshal.SizeOf<DriverInfo>() };
        Check(SetupDiEnumDriverInfoW(set, ref device, CompatibleDrivers, 0, ref driver));
        Check(DiInstallDevice(IntPtr.Zero, set, ref device, ref driver, 0, out var reboot));

        var owned = NewDeviceInfo();
        Check(SetupDiOpenDeviceInfoW(set, InstanceId, IntPtr.Zero, 0, ref owned));
        if (owned.DevInst != device.DevInst || !VirtualDisplayControlService.HasBundledAdapterHardwareId())
            throw new IOException("The new virtual display adapter did not match PiuLink ownership.");
        // Driver binding can discard the friendly name set during registration.
        SetProperty(set, ref owned, 12, Name + "\0"); // SPDRP_FRIENDLYNAME
        // The class installer can request a reboot even when this exact devnode is already
        // running. Complete setup only when Windows verifies the start and persistent stop.
        if (!WaitForDeviceState(owned.DevInst, started: true))
            throw new IOException(reboot
                ? "The virtual display needs a restart before Windows can use it."
                : "Windows did not start the installed virtual display adapter.");
        if (!VirtualDisplayControlService.IsBundledAdapter())
            throw new IOException("Windows did not retain the new virtual display's ownership marker.");
        VirtualDisplayControlService.UpgradeVddSettingsXml();
        // Leaving the newly created device disabled preserves pre-install availability.
        var result = CM_Disable_DevNode(owned.DevInst, DisableWithoutUi | DisablePersistently);
        if (result != 0)
            throw new IOException($"Windows could not disable the new virtual display adapter (CONFIGRET 0x{result:X}).");
        if (!WaitForDeviceState(owned.DevInst, started: false))
            throw new IOException("Windows did not confirm that the new virtual display adapter was disabled.");
    }

    private static bool WaitForDeviceState(uint device, bool started)
    {
        var expectedProblem = started ? 0u : DeviceDisabled;
        for (var attempt = 0; attempt < 60; attempt++)
        {
            if (CM_Get_DevNode_Status(out var status, out var problem, device, 0) == 0 &&
                problem == expectedProblem && ((status & DeviceStarted) != 0) == started)
                return true;
            Thread.Sleep(250);
        }
        return false;
    }

    internal static void Rollback(Guid product)
    {
        using (var journal = Registry.LocalMachine.OpenSubKey(Journal(product)))
        {
            if (!string.Equals(journal?.GetValue("Instance") as string, InstanceId, StringComparison.OrdinalIgnoreCase) ||
                !string.Equals(journal?.GetValue("HardwareId") as string, HardwareId, StringComparison.OrdinalIgnoreCase))
                return;
        }
        using var set = OpenDisplaySet();
        var device = NewDeviceInfo();
        if (SetupDiOpenDeviceInfoW(set, InstanceId, IntPtr.Zero, 0, ref device))
        {
            // The active MSI journal covers failures that precede the post-bind marker.
            if (!VirtualDisplayControlService.HasBundledAdapterHardwareId())
                throw new IOException("The virtual display rollback device does not match the transaction hardware.");
            Check(SetupDiCallClassInstaller(RemoveDevice, set, ref device));
        }
        else if (Marshal.GetLastWin32Error() != unchecked((int)0xe000020b)) // ERROR_NO_SUCH_DEVINST
        {
            throw new Win32Exception();
        }
        Finish(product);
    }

    internal static void Finish(Guid product)
    {
        using var journal = Registry.LocalMachine.OpenSubKey(JournalRoot, writable: true);
        journal?.DeleteSubKey(product.ToString("N"), throwOnMissingSubKey: false);
    }

    private static DisplaySet OpenDisplaySet()
    {
        var set = SetupDiCreateDeviceInfoList(in DisplayClass, IntPtr.Zero);
        if (set.IsInvalid)
        {
            var error = Marshal.GetLastWin32Error();
            set.Dispose();
            throw new Win32Exception(error);
        }
        return set;
    }

    private static DeviceInfo NewDeviceInfo() => new() { Size = Marshal.SizeOf<DeviceInfo>() };

    private static void SetProperty(DisplaySet set, ref DeviceInfo device, uint property, string value)
    {
        var bytes = Encoding.Unicode.GetBytes(value);
        Check(SetupDiSetDeviceRegistryPropertyW(set, ref device, property, bytes, bytes.Length));
    }

    private static void Check(bool ok)
    {
        if (!ok) throw new Win32Exception();
    }

    private sealed class DisplaySet : Microsoft.Win32.SafeHandles.SafeHandleMinusOneIsInvalid
    {
        public DisplaySet() : base(true) { }
        protected override bool ReleaseHandle() => SetupDiDestroyDeviceInfoList(handle);
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct DeviceInfo
    {
        internal int Size;
        internal Guid ClassGuid;
        internal uint DevInst;
        private UIntPtr _reserved;
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct InstallParams
    {
        internal int Size;
        internal uint Flags;
        internal uint FlagsEx;
        private IntPtr _window;
        private IntPtr _messageHandler;
        private IntPtr _messageContext;
        private IntPtr _fileQueue;
        private UIntPtr _classInstallReserved;
        private uint _reserved;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)]
        internal string DriverPath;
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct DriverInfo
    {
        internal int Size;
        private uint _driverType;
        private UIntPtr _reserved;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)]
        private string _description;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)]
        private string _manufacturer;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)]
        private string _provider;
        private System.Runtime.InteropServices.ComTypes.FILETIME _date;
        private ulong _version;
    }

    [DllImport("setupapi.dll", ExactSpelling = true)]
    internal static extern bool SetupSetNonInteractiveMode(bool nonInteractive);
    [DllImport("setupapi.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    private static extern bool SetupCopyOEMInfW(string inf, string? media, int mediaType, uint copyStyle,
        IntPtr destination, uint destinationSize, IntPtr requiredSize, IntPtr destinationComponent);
    [DllImport("setupapi.dll", ExactSpelling = true, SetLastError = true)]
    private static extern DisplaySet SetupDiCreateDeviceInfoList(in Guid deviceClass, IntPtr parent);
    [DllImport("setupapi.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    private static extern bool SetupDiCreateDeviceInfoW(DisplaySet set, string id, in Guid deviceClass,
        string name, IntPtr parent, uint flags, ref DeviceInfo device);
    [DllImport("setupapi.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    private static extern bool SetupDiOpenDeviceInfoW(DisplaySet set, string id, IntPtr parent,
        uint flags, ref DeviceInfo device);
    [DllImport("setupapi.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    private static extern bool SetupDiSetDeviceRegistryPropertyW(DisplaySet set, ref DeviceInfo device,
        uint property, byte[] buffer, int length);
    [DllImport("setupapi.dll", ExactSpelling = true, SetLastError = true)]
    private static extern bool SetupDiCallClassInstaller(uint action, DisplaySet set, ref DeviceInfo device);
    [DllImport("setupapi.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    private static extern bool SetupDiGetDeviceInstallParamsW(DisplaySet set, ref DeviceInfo device,
        ref InstallParams parameters);
    [DllImport("setupapi.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    private static extern bool SetupDiSetDeviceInstallParamsW(DisplaySet set, ref DeviceInfo device,
        ref InstallParams parameters);
    [DllImport("setupapi.dll", ExactSpelling = true, SetLastError = true)]
    private static extern bool SetupDiBuildDriverInfoList(DisplaySet set, ref DeviceInfo device, uint type);
    [DllImport("setupapi.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    private static extern bool SetupDiEnumDriverInfoW(DisplaySet set, ref DeviceInfo device,
        uint type, uint index, ref DriverInfo driver);
    [DllImport("newdev.dll", ExactSpelling = true, SetLastError = true)]
    private static extern bool DiInstallDevice(IntPtr parent, DisplaySet set, ref DeviceInfo device,
        ref DriverInfo driver, uint flags, out bool reboot);
    [DllImport("setupapi.dll", ExactSpelling = true)]
    private static extern bool SetupDiDestroyDeviceInfoList(IntPtr set);
    [DllImport("cfgmgr32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern uint CM_Locate_DevNodeW(out uint devInst, string pDeviceID, uint ulFlags);
    [DllImport("cfgmgr32.dll", ExactSpelling = true)]
    private static extern uint CM_Enable_DevNode(uint device, uint flags);
    [DllImport("cfgmgr32.dll", ExactSpelling = true)]
    private static extern uint CM_Disable_DevNode(uint device, uint flags);
    [DllImport("cfgmgr32.dll", ExactSpelling = true)]
    private static extern uint CM_Get_DevNode_Status(out uint status, out uint problem, uint device, uint flags);
}
