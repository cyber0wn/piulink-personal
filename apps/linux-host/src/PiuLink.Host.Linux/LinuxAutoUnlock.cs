using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;

namespace PiuLink.Host.Linux;

internal static class LinuxAutoUnlock
{
    private const int MaxCredentialChars = 128;
    private static readonly TimeSpan Cooldown = TimeSpan.FromSeconds(10);
    private static readonly object Gate = new();
    private static bool s_inProgress;
    private static DateTime s_lastAttemptUtc = DateTime.MinValue;

    internal static bool IsValidCredential(string? credential) =>
        !string.IsNullOrEmpty(credential)
        && credential.Length <= MaxCredentialChars
        && !credential.Contains('\0');

    internal static bool IsScreenLocked()
    {
        if (SystemdBus.TryIsSessionLocked(out bool locked))
            return locked;
        return GdbusScreensaverLocked();
    }

    internal static string Trigger(string credential)
    {
        if (!IsValidCredential(credential))
            return "unavailable";
        if (!IsScreenLocked())
            return "already_unlocked";
        if (!SystemdBus.CanAttemptReauthentication())
            return "unavailable";

        var now = DateTime.UtcNow;
        lock (Gate)
        {
            if (s_inProgress || now - s_lastAttemptUtc < Cooldown)
                return "cooldown";
            s_inProgress = true;
            s_lastAttemptUtc = now;
        }

        byte[] secretUtf8 = Encoding.UTF8.GetBytes(credential);
        try
        {
            var thread = new Thread(() =>
            {
                try
                {
                    if (IsScreenLocked()) SystemdBus.TryGdmReauthenticate(secretUtf8);
                }
                catch (Exception error)
                {
                    // A missing authentication service must not terminate the management process.
                    Console.Error.WriteLine($"GDM reauthentication unavailable ({error.GetType().Name}).");
                }
                finally
                {
                    CryptographicOperations.ZeroMemory(secretUtf8);
                    lock (Gate) s_inProgress = false;
                }
            })
            {
                IsBackground = true,
                Name = "piulink-auto-unlock",
            };
            thread.Start();
            return "started";
        }
        catch
        {
            CryptographicOperations.ZeroMemory(secretUtf8);
            lock (Gate) s_inProgress = false;
            return "unavailable";
        }
    }



    private static bool GdbusScreensaverLocked()
    {
        (string Dest, string Path)[] services =
        [
            ("org.freedesktop.ScreenSaver", "/ScreenSaver"),
            ("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver"),
            ("org.cinnamon.ScreenSaver", "/org/cinnamon/ScreenSaver"),
            ("org.mate.ScreenSaver", "/org/mate/ScreenSaver"),
            ("org.xfce.ScreenSaver", "/org/xfce/ScreenSaver"),
        ];
        foreach (var (dest, path) in services)
        {
            try
            {
                var psi = new ProcessStartInfo("gdbus")
                {
                    RedirectStandardOutput = true,
                    RedirectStandardError = true,
                    UseShellExecute = false,
                };
                psi.ArgumentList.Add("call");
                psi.ArgumentList.Add("--session");
                psi.ArgumentList.Add("--dest");
                psi.ArgumentList.Add(dest);
                psi.ArgumentList.Add("--object-path");
                psi.ArgumentList.Add(path);
                psi.ArgumentList.Add("--method");
                psi.ArgumentList.Add($"{dest}.GetActive");
                using var proc = Process.Start(psi);
                if (proc is null) continue;
                var stdout = proc.StandardOutput.ReadToEnd();
                if (proc.WaitForExit(1000) && proc.ExitCode == 0 && stdout.Contains("true", StringComparison.Ordinal))
                    return true;
            }
            catch { }
        }
        return false;
    }

    private static class SystemdBus
    {
        internal enum GdmOutcome { Accepted, Rejected, Unavailable }

        private const ulong CallTimeoutUsec = 2_000_000;
        private const string LoginSvc = "org.freedesktop.login1";
        private const string LoginPath = "/org/freedesktop/login1";
        private const string LoginMgr = "org.freedesktop.login1.Manager";
        private const string LoginSession = "org.freedesktop.login1.Session";
        private const string GdmSvc = "org.gnome.DisplayManager";
        private const string GdmMgrPath = "/org/gnome/DisplayManager/Manager";
        private const string GdmMgrIface = "org.gnome.DisplayManager.Manager";
        private const string GdmVerifierPath = "/org/gnome/DisplayManager/Session";
        private const string GdmVerifierIface = "org.gnome.DisplayManager.UserVerifier";
        private const string GdmServiceName = "gdm-password";

        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnOutPtr(out IntPtr ret);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnBusSetStr(IntPtr bus, IntPtr str);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnBusSetTimeout(IntPtr bus, ulong usec);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnBusOp(IntPtr bus);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate IntPtr FnUnref(IntPtr ptr);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnNewCall(IntPtr bus, out IntPtr msg, IntPtr dest, IntPtr path, IntPtr iface, IntPtr member);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnMsgSensitive(IntPtr msg);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnAppendBasic(IntPtr msg, sbyte type, IntPtr val);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnReadBasic(IntPtr msg, sbyte type, out IntPtr val);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnBusCall(IntPtr bus, IntPtr msg, ulong usec, IntPtr err, out IntPtr reply);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnGetPropBool(IntPtr bus, IntPtr dest, IntPtr path, IntPtr iface, IntPtr member, IntPtr err, sbyte type, out int val);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnGetPropStr(IntPtr bus, IntPtr dest, IntPtr path, IntPtr iface, IntPtr member, IntPtr err, out IntPtr val);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnBusProcess(IntPtr bus, out IntPtr msg);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnBusWait(IntPtr bus, ulong usec);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnIsSignal(IntPtr msg, IntPtr iface, IntPtr member);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate IntPtr FnMsgStr(IntPtr msg);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnPidSession(int pid, out IntPtr session);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnUidDisplay(uint uid, out IntPtr session);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnSessionUid(IntPtr id, out uint uid);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnSessionInt(IntPtr id);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FnSessionStr(IntPtr id, out IntPtr val);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate uint FnUid();
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate void FnFree(IntPtr ptr);

        private sealed class Api
        {
            public required FnOutPtr sd_bus_open_system;
            public required FnOutPtr sd_bus_new;
            public required FnBusSetStr sd_bus_set_address;
            public required FnBusSetTimeout sd_bus_set_method_call_timeout;
            public required FnBusOp sd_bus_start;
            public required FnUnref sd_bus_flush_close_unref;
            public required FnNewCall sd_bus_message_new_method_call;
            public required FnMsgSensitive sd_bus_message_sensitive;
            public required FnAppendBasic sd_bus_message_append_basic;
            public required FnReadBasic sd_bus_message_read_basic;
            public required FnUnref sd_bus_message_unref;
            public required FnBusCall sd_bus_call;
            public required FnGetPropBool sd_bus_get_property_trivial;
            public required FnGetPropStr sd_bus_get_property_string;
            public required FnBusProcess sd_bus_process;
            public required FnBusWait sd_bus_wait;
            public required FnIsSignal sd_bus_message_is_signal;
            public required FnMsgStr sd_bus_message_get_path;
            public required FnMsgStr sd_bus_message_get_member;
            public required FnPidSession sd_pid_get_session;
            public required FnUidDisplay sd_uid_get_display;
            public required FnSessionUid sd_session_get_uid;
            public required FnSessionInt sd_session_is_active;
            public required FnSessionInt sd_session_is_remote;
            public required FnSessionStr sd_session_get_class;
            public required FnSessionStr sd_session_get_seat;
            public required FnSessionStr sd_session_get_service;
            public required FnSessionStr sd_session_get_type;
            public required FnUid getuid;
            public required FnUid geteuid;
            public required FnFree free;
        }

        private static readonly Lazy<Api?> s_api = new(LoadApi);

        private static Api? LoadApi()
        {
            if (!OperatingSystem.IsLinux())
                return null;
            if (!NativeLibrary.TryLoad("libsystemd.so.0", out var lib) ||
                !NativeLibrary.TryLoad("libc.so.6", out var libc))
                return null;

            T? Get<T>(IntPtr handle, string name) where T : Delegate =>
                NativeLibrary.TryGetExport(handle, name, out var sym)
                    ? Marshal.GetDelegateForFunctionPointer<T>(sym)
                    : null;

            var api = new Api
            {
                sd_bus_open_system = Get<FnOutPtr>(lib, "sd_bus_open_system")!,
                sd_bus_new = Get<FnOutPtr>(lib, "sd_bus_new")!,
                sd_bus_set_address = Get<FnBusSetStr>(lib, "sd_bus_set_address")!,
                sd_bus_set_method_call_timeout = Get<FnBusSetTimeout>(lib, "sd_bus_set_method_call_timeout")!,
                sd_bus_start = Get<FnBusOp>(lib, "sd_bus_start")!,
                sd_bus_flush_close_unref = Get<FnUnref>(lib, "sd_bus_flush_close_unref")!,
                sd_bus_message_new_method_call = Get<FnNewCall>(lib, "sd_bus_message_new_method_call")!,
                sd_bus_message_sensitive = Get<FnMsgSensitive>(lib, "sd_bus_message_sensitive")!,
                sd_bus_message_append_basic = Get<FnAppendBasic>(lib, "sd_bus_message_append_basic")!,
                sd_bus_message_read_basic = Get<FnReadBasic>(lib, "sd_bus_message_read_basic")!,
                sd_bus_message_unref = Get<FnUnref>(lib, "sd_bus_message_unref")!,
                sd_bus_call = Get<FnBusCall>(lib, "sd_bus_call")!,
                sd_bus_get_property_trivial = Get<FnGetPropBool>(lib, "sd_bus_get_property_trivial")!,
                sd_bus_get_property_string = Get<FnGetPropStr>(lib, "sd_bus_get_property_string")!,
                sd_bus_process = Get<FnBusProcess>(lib, "sd_bus_process")!,
                sd_bus_wait = Get<FnBusWait>(lib, "sd_bus_wait")!,
                sd_bus_message_is_signal = Get<FnIsSignal>(lib, "sd_bus_message_is_signal")!,
                sd_bus_message_get_path = Get<FnMsgStr>(lib, "sd_bus_message_get_path")!,
                sd_bus_message_get_member = Get<FnMsgStr>(lib, "sd_bus_message_get_member")!,
                sd_pid_get_session = Get<FnPidSession>(lib, "sd_pid_get_session")!,
                sd_uid_get_display = Get<FnUidDisplay>(lib, "sd_uid_get_display")!,
                sd_session_get_uid = Get<FnSessionUid>(lib, "sd_session_get_uid")!,
                sd_session_is_active = Get<FnSessionInt>(lib, "sd_session_is_active")!,
                sd_session_is_remote = Get<FnSessionInt>(lib, "sd_session_is_remote")!,
                sd_session_get_class = Get<FnSessionStr>(lib, "sd_session_get_class")!,
                sd_session_get_seat = Get<FnSessionStr>(lib, "sd_session_get_seat")!,
                sd_session_get_service = Get<FnSessionStr>(lib, "sd_session_get_service")!,
                sd_session_get_type = Get<FnSessionStr>(lib, "sd_session_get_type")!,
                getuid = Get<FnUid>(libc, "getuid")!,
                geteuid = Get<FnUid>(libc, "geteuid")!,
                free = Get<FnFree>(libc, "free")!,
            };

            return api.sd_bus_open_system is not null && api.getuid is not null && api.free is not null
                ? api
                : null;
        }

        private static string TakeOwnedString(Api api, IntPtr ptr)
        {
            if (ptr == IntPtr.Zero) return string.Empty;
            var s = Marshal.PtrToStringUTF8(ptr) ?? string.Empty;
            api.free(ptr);
            return s;
        }

        private static string? CurrentSessionId(Api api)
        {
            var id = api.sd_pid_get_session(0, out var raw) >= 0 && raw != IntPtr.Zero
                ? TakeOwnedString(api, raw)
                : api.sd_uid_get_display(api.getuid(), out raw) >= 0 && raw != IntPtr.Zero
                    ? TakeOwnedString(api, raw)
                    : null;
            if (string.IsNullOrEmpty(id)) return null;
            var inherited = Environment.GetEnvironmentVariable("XDG_SESSION_ID");
            if (!string.IsNullOrEmpty(inherited) && inherited != id) return null;
            return id;
        }

        private static IntPtr AllocUtf8(string s) => Marshal.StringToCoTaskMemUTF8(s);

        private static bool QuerySessionState(Api api, string sessionId, out bool locked, out string username)
        {
            locked = false;
            username = string.Empty;
            if (api.sd_bus_open_system(out var bus) < 0 || bus == IntPtr.Zero)
                return false;
            api.sd_bus_set_method_call_timeout(bus, CallTimeoutUsec);

            IntPtr pSvc = AllocUtf8(LoginSvc), pPath = AllocUtf8(LoginPath), pMgr = AllocUtf8(LoginMgr),
                   pMem = AllocUtf8("GetSession"), pId = AllocUtf8(sessionId), pSessIface = AllocUtf8(LoginSession),
                   pLockedProp = AllocUtf8("LockedHint"), pNameProp = AllocUtf8("Name");
            IntPtr call = IntPtr.Zero, reply = IntPtr.Zero;
            try
            {
                if (api.sd_bus_message_new_method_call(bus, out call, pSvc, pPath, pMgr, pMem) < 0 ||
                    api.sd_bus_message_append_basic(call, (sbyte)'s', pId) < 0 ||
                    api.sd_bus_call(bus, call, CallTimeoutUsec, IntPtr.Zero, out reply) < 0 ||
                    reply == IntPtr.Zero ||
                    api.sd_bus_message_read_basic(reply, (sbyte)'o', out var objPath) <= 0 ||
                    objPath == IntPtr.Zero)
                    return false;

                if (api.sd_bus_get_property_trivial(bus, pSvc, objPath, pSessIface, pLockedProp, IntPtr.Zero, (sbyte)'b', out int rawLocked) < 0)
                    return false;
                locked = rawLocked != 0;
                if (api.sd_bus_get_property_string(bus, pSvc, objPath, pSessIface, pNameProp, IntPtr.Zero, out var nameRaw) >= 0)
                    username = TakeOwnedString(api, nameRaw);
                return true;
            }
            finally
            {
                if (reply != IntPtr.Zero) api.sd_bus_message_unref(reply);
                if (call != IntPtr.Zero) api.sd_bus_message_unref(call);
                api.sd_bus_flush_close_unref(bus);
                Marshal.FreeCoTaskMem(pSvc); Marshal.FreeCoTaskMem(pPath); Marshal.FreeCoTaskMem(pMgr);
                Marshal.FreeCoTaskMem(pMem); Marshal.FreeCoTaskMem(pId); Marshal.FreeCoTaskMem(pSessIface);
                Marshal.FreeCoTaskMem(pLockedProp); Marshal.FreeCoTaskMem(pNameProp);
            }
        }

        internal static bool TryIsSessionLocked(out bool locked)
        {
            locked = false;
            var api = s_api.Value;
            if (api is null) return false;
            var id = CurrentSessionId(api);
            if (id is null) return false;
            return QuerySessionState(api, id, out locked, out _);
        }

        internal static bool CanAttemptReauthentication() => s_api.Value is not null &&
            ($":{Environment.GetEnvironmentVariable("XDG_CURRENT_DESKTOP")}:").Contains(":GNOME:", StringComparison.Ordinal);

        internal static GdmOutcome TryGdmReauthenticate(byte[] secretUtf8)
        {
            var api = s_api.Value;
            if (api is null) return GdmOutcome.Unavailable;
            uint uid = api.getuid();
            if (uid == 0 || api.geteuid() != uid) return GdmOutcome.Unavailable;
            var desktop = Environment.GetEnvironmentVariable("XDG_CURRENT_DESKTOP");
            if (string.IsNullOrEmpty(desktop) || !$":{desktop}:".Contains(":GNOME:", StringComparison.Ordinal))
                return GdmOutcome.Unavailable;

            var sessionId = CurrentSessionId(api);
            if (sessionId is null) return GdmOutcome.Unavailable;

            IntPtr pId = AllocUtf8(sessionId);
            try
            {
                if (api.sd_session_get_uid(pId, out uint owner) < 0 || owner != uid ||
                    api.sd_session_is_active(pId) <= 0 || api.sd_session_is_remote(pId) != 0)
                    return GdmOutcome.Unavailable;

                string Prop(FnSessionStr fn) => fn(pId, out var raw) >= 0 ? TakeOwnedString(api, raw) : string.Empty;
                if (Prop(api.sd_session_get_class) != "user" ||
                    string.IsNullOrEmpty(Prop(api.sd_session_get_seat)) ||
                    !Prop(api.sd_session_get_service).StartsWith("gdm-", StringComparison.Ordinal))
                    return GdmOutcome.Unavailable;

                var type = Prop(api.sd_session_get_type);
                if (type is not ("wayland" or "x11")) return GdmOutcome.Unavailable;
            }
            finally
            {
                Marshal.FreeCoTaskMem(pId);
            }

            if (!QuerySessionState(api, sessionId, out bool locked, out var username) || !locked || string.IsNullOrEmpty(username))
                return GdmOutcome.Unavailable;

            try
            {
                var psi = new ProcessStartInfo("/usr/bin/gsettings")
                {
                    RedirectStandardOutput = true, RedirectStandardError = true, UseShellExecute = false
                };
                psi.ArgumentList.Add("get");
                psi.ArgumentList.Add("org.gnome.login-screen");
                psi.ArgumentList.Add("enable-password-authentication");
                using var proc = Process.Start(psi);
                if (proc is null || !proc.WaitForExit(1000) || proc.ExitCode != 0 ||
                    proc.StandardOutput.ReadToEnd().Trim() != "true")
                    return GdmOutcome.Unavailable;
            }
            catch { return GdmOutcome.Unavailable; }

            if (api.sd_bus_open_system(out var sysBus) < 0 || sysBus == IntPtr.Zero)
                return GdmOutcome.Unavailable;
            api.sd_bus_set_method_call_timeout(sysBus, CallTimeoutUsec);

            IntPtr pGdmSvc = AllocUtf8(GdmSvc), pGdmMgrPath = AllocUtf8(GdmMgrPath), pGdmMgrIface = AllocUtf8(GdmMgrIface),
                   pOpenMem = AllocUtf8("OpenReauthenticationChannel"), pUser = AllocUtf8(username),
                   pVerifierPath = AllocUtf8(GdmVerifierPath), pVerifierIface = AllocUtf8(GdmVerifierIface),
                   pBeginMem = AllocUtf8("BeginVerificationForUser"), pAnswerMem = AllocUtf8("AnswerQuery"),
                   pServiceName = AllocUtf8(GdmServiceName);

            IntPtr openCall = IntPtr.Zero, openReply = IntPtr.Zero, peerBus = IntPtr.Zero, beginCall = IntPtr.Zero, beginReply = IntPtr.Zero;
            try
            {
                if (api.sd_bus_message_new_method_call(sysBus, out openCall, pGdmSvc, pGdmMgrPath, pGdmMgrIface, pOpenMem) < 0 ||
                    api.sd_bus_message_append_basic(openCall, (sbyte)'s', pUser) < 0 ||
                    api.sd_bus_call(sysBus, openCall, CallTimeoutUsec, IntPtr.Zero, out openReply) < 0 ||
                    openReply == IntPtr.Zero ||
                    api.sd_bus_message_read_basic(openReply, (sbyte)'s', out var addrPtr) <= 0 ||
                    addrPtr == IntPtr.Zero)
                    return GdmOutcome.Unavailable;

                var addr = Marshal.PtrToStringUTF8(addrPtr) ?? string.Empty;
                if (!addr.StartsWith("unix:", StringComparison.Ordinal))
                    return GdmOutcome.Unavailable;

                if (api.sd_bus_new(out peerBus) < 0 || peerBus == IntPtr.Zero ||
                    api.sd_bus_set_address(peerBus, addrPtr) < 0 ||
                    api.sd_bus_set_method_call_timeout(peerBus, CallTimeoutUsec) < 0 ||
                    api.sd_bus_start(peerBus) < 0)
                    return GdmOutcome.Unavailable;

                if (api.sd_bus_message_new_method_call(peerBus, out beginCall, IntPtr.Zero, pVerifierPath, pVerifierIface, pBeginMem) < 0 ||
                    api.sd_bus_message_append_basic(beginCall, (sbyte)'s', pServiceName) < 0 ||
                    api.sd_bus_message_append_basic(beginCall, (sbyte)'s', pUser) < 0 ||
                    api.sd_bus_call(peerBus, beginCall, CallTimeoutUsec, IntPtr.Zero, out beginReply) < 0)
                    return GdmOutcome.Unavailable;

                var deadline = DateTime.UtcNow.AddSeconds(15);
                bool answered = false;
                while (DateTime.UtcNow < deadline)
                {
                    int rc = api.sd_bus_process(peerBus, out var sig);
                    try
                    {
                        if (rc < 0) break;
                        if (rc == 0)
                        {
                            if (api.sd_bus_wait(peerBus, 100_000) < 0) break;
                            continue;
                        }
                        if (sig == IntPtr.Zero || api.sd_bus_message_is_signal(sig, pVerifierIface, IntPtr.Zero) == 0)
                            continue;
                        if (Marshal.PtrToStringUTF8(api.sd_bus_message_get_path(sig)) != GdmVerifierPath)
                            continue;
                        if (api.sd_bus_message_read_basic(sig, (sbyte)'s', out var svcPtr) <= 0 ||
                            Marshal.PtrToStringUTF8(svcPtr) != GdmServiceName)
                            continue;
                        var member = Marshal.PtrToStringUTF8(api.sd_bus_message_get_member(sig));
                        if (member == "SecretInfoQuery")
                        {
                            if (answered || !QuerySessionState(api, sessionId, out bool stillLocked, out _) || !stillLocked)
                                break;
                            var secBuf = new byte[secretUtf8.Length + 1];
                            Buffer.BlockCopy(secretUtf8, 0, secBuf, 0, secretUtf8.Length);
                            IntPtr pSec = Marshal.AllocCoTaskMem(secBuf.Length);
                            Marshal.Copy(secBuf, 0, pSec, secBuf.Length);
                            Array.Clear(secBuf, 0, secBuf.Length);
                            IntPtr ansCall = IntPtr.Zero, ansReply = IntPtr.Zero;
                            try
                            {
                                if (api.sd_bus_message_new_method_call(peerBus, out ansCall, IntPtr.Zero, pVerifierPath, pVerifierIface, pAnswerMem) < 0)
                                    break;
                                api.sd_bus_message_sensitive(ansCall);
                                if (api.sd_bus_message_append_basic(ansCall, (sbyte)'s', pServiceName) < 0 ||
                                    api.sd_bus_message_append_basic(ansCall, (sbyte)'s', pSec) < 0 ||
                                    api.sd_bus_call(peerBus, ansCall, CallTimeoutUsec, IntPtr.Zero, out ansReply) < 0)
                                    break;
                                answered = true;
                            }
                            finally
                            {
                                var zeros = new byte[secretUtf8.Length + 1];
                                Marshal.Copy(zeros, 0, pSec, zeros.Length);
                                Marshal.FreeCoTaskMem(pSec);
                                if (ansReply != IntPtr.Zero) api.sd_bus_message_unref(ansReply);
                                if (ansCall != IntPtr.Zero) api.sd_bus_message_unref(ansCall);
                            }
                        }
                        else if (member == "VerificationComplete")
                        {
                            if (!answered) break;
                            var unlockDeadline = DateTime.UtcNow.AddSeconds(5);
                            while (DateTime.UtcNow < unlockDeadline)
                            {
                                if (QuerySessionState(api, sessionId, out bool nowLocked, out _) && !nowLocked)
                                    return GdmOutcome.Accepted;
                                Thread.Sleep(100);
                            }
                            break;
                        }
                        else if (member == "VerificationFailed")
                        {
                            return answered ? GdmOutcome.Rejected : GdmOutcome.Unavailable;
                        }
                        else if (member is "InfoQuery" or "ServiceUnavailable" or "ConversationStopped")
                        {
                            break;
                        }
                    }
                    finally
                    {
                        if (sig != IntPtr.Zero) api.sd_bus_message_unref(sig);
                    }
                }
                return GdmOutcome.Unavailable;
            }
            finally
            {
                if (beginReply != IntPtr.Zero) api.sd_bus_message_unref(beginReply);
                if (beginCall != IntPtr.Zero) api.sd_bus_message_unref(beginCall);
                if (peerBus != IntPtr.Zero) api.sd_bus_flush_close_unref(peerBus);
                if (openReply != IntPtr.Zero) api.sd_bus_message_unref(openReply);
                if (openCall != IntPtr.Zero) api.sd_bus_message_unref(openCall);
                api.sd_bus_flush_close_unref(sysBus);
                Marshal.FreeCoTaskMem(pGdmSvc); Marshal.FreeCoTaskMem(pGdmMgrPath); Marshal.FreeCoTaskMem(pGdmMgrIface);
                Marshal.FreeCoTaskMem(pOpenMem); Marshal.FreeCoTaskMem(pUser); Marshal.FreeCoTaskMem(pVerifierPath);
                Marshal.FreeCoTaskMem(pVerifierIface); Marshal.FreeCoTaskMem(pBeginMem); Marshal.FreeCoTaskMem(pAnswerMem);
                Marshal.FreeCoTaskMem(pServiceName);
            }
        }
    }
}
