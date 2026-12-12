using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

[assembly: System.Runtime.CompilerServices.InternalsVisibleTo("PiuLink.Transfer.E2E")]

namespace PiuLink.Client.Core.Networking;

internal static class NativeFileTransfer
{
    private const string Library = "piulink_file_transfer";
    private const int MaximumSavedName = 1024;

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate int ContinueTransfer();

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, EntryPoint = "pl_file_transfer_read_header")]
    internal static extern int ReadHeader(byte[] input, nuint length, [Out] ulong[] fields);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, EntryPoint = "pl_file_transfer_write_header")]
    internal static extern int WriteHeader([In, Out] byte[] output, nuint capacity, ushort device, ushort token, ushort name, ulong size);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, EntryPoint = "pl_file_transfer_inbox_open")]
    private static extern InboxHandle OpenInbox([MarshalAs(UnmanagedType.LPWStr)] string path, nuint pathLength,
        byte[] name, nuint nameLength, ulong size);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, EntryPoint = "pl_file_transfer_inbox_write")]
    private static extern int WriteInbox(InboxHandle inbox, byte[] data, nuint count);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, EntryPoint = "pl_file_transfer_inbox_commit")]
    private static extern nuint CommitInbox(InboxHandle inbox, [Out] byte[] name, nuint capacity, ContinueTransfer alive);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, EntryPoint = "pl_file_transfer_inbox_close")]
    private static extern void CloseInbox(IntPtr inbox);

    internal static void CheckAvailable()
    {
        try
        {
            if (WriteHeader(new byte[22], 22, 8, 32, 1, 0) != 1)
                throw new IOException("无法初始化文件传输组件。");
        }
        catch (Exception error) when (error is DllNotFoundException or EntryPointNotFoundException or BadImageFormatException)
        {
            throw new IOException("缺少 Windows 文件传输组件。请使用完整客户端安装包。", error);
        }
    }

    internal static InboxHandle Open(string folder, byte[] name, ulong size)
    {
        var inbox = OpenInbox(folder, (nuint)folder.Length, name, (nuint)name.Length, size);
        if (!inbox.IsInvalid) return inbox;
        inbox.Dispose();
        throw new IOException("无法打开接收文件。请检查文件名、下载目录及可用磁盘空间。");
    }

    internal static void Write(InboxHandle inbox, byte[] data, int count)
    {
        if (WriteInbox(inbox, data, (nuint)count) != 1) throw new IOException("无法写入接收文件。");
    }

    internal static string Commit(InboxHandle inbox, CancellationToken token)
    {
        var bytes = new byte[MaximumSavedName];
        var count = CommitInbox(inbox, bytes, (nuint)bytes.Length, () => token.IsCancellationRequested ? 0 : 1);
        if (count == 0)
        {
            token.ThrowIfCancellationRequested();
            throw new IOException("无法保存接收文件。请检查下载目录和可用磁盘空间。");
        }
        return System.Text.Encoding.UTF8.GetString(bytes, 0, checked((int)count));
    }

    internal sealed class InboxHandle() : SafeHandleZeroOrMinusOneIsInvalid(true)
    {
        protected override bool ReleaseHandle()
        {
            CloseInbox(handle);
            return true;
        }
    }
}
