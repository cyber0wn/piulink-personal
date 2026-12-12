using System.Reflection;
using System.Runtime.InteropServices;
using System.Text.Encodings.Web;
using System.Text.Json;
using System.Text.RegularExpressions;
using Avalonia.Controls;
using Avalonia.Platform;
using Avalonia.Threading;

namespace PiuLink.Mac;

internal sealed class MacMatteWebHost : NativeControlHost
{
    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
        Encoder = JavaScriptEncoder.Default,
    };
    private static readonly Lazy<string> Markup = new(LoadMarkup);
    private static readonly Lazy<NativeApi?> Native = new(LoadNative);
    private readonly MessageCallback receive;
    private readonly LifecycleCallback lifecycle;
    private TaskCompletionSource ready = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private IDisposable? loadDeadline;
    private IntPtr view;
    private int viewGeneration;
    private bool recoveryAttempted;
    private string serialized = "{}";

    internal static bool IsAvailable => OperatingSystem.IsMacOS() && Native.Value != null;
    internal event Action<JsonElement>? CommandReceived;
    internal event Action? StateChanged;
    internal Task Ready => ready.Task;
    internal bool IsOperational { get; private set; }
    internal bool NeedsRetry { get; private set; }
    internal bool CanRetry => NeedsRetry && view != IntPtr.Zero;

    internal MacMatteWebHost()
    {
        receive = pointer =>
        {
            var message = Marshal.PtrToStringUTF8(pointer);
            if (message == null) return;
            int generation = Volatile.Read(ref viewGeneration);
            Dispatcher.UIThread.Post(() =>
            {
                if (view == IntPtr.Zero || generation != Volatile.Read(ref viewGeneration) || !IsOperational) return;
                try
                {
                    using var parsed = JsonDocument.Parse(message);
                    if (parsed.RootElement.ValueKind != JsonValueKind.Object ||
                        !parsed.RootElement.TryGetProperty("action", out var action) || action.ValueKind != JsonValueKind.String)
                        return;
                    CommandReceived?.Invoke(parsed.RootElement.Clone());
                }
                catch (JsonException) { }
            });
        };
        lifecycle = kind =>
        {
            // Invalidate commands queued by the failed document before the UI dispatches recovery.
            int generation = kind == ViewEvent.Failed ? Interlocked.Increment(ref viewGeneration) : Volatile.Read(ref viewGeneration);
            Dispatcher.UIThread.Post(() =>
            {
                if (view == IntPtr.Zero || generation != Volatile.Read(ref viewGeneration) || NeedsRetry) return;
                switch (kind)
                {
                    case ViewEvent.Loaded: Native.Value?.SetState(view, serialized); break;
                    case ViewEvent.Presented:
                        StopLoadDeadline();
                        IsOperational = true;
                        ready.TrySetResult();
                        StateChanged?.Invoke();
                        break;
                    case ViewEvent.Failed: Recover(); break;
                }
            });
        };
    }

    internal void Update(object state)
    {
        var json = JsonSerializer.Serialize(state, JsonOptions);
        if (serialized == json) return;
        serialized = json;
        if (view != IntPtr.Zero && !NeedsRetry) Native.Value?.SetState(view, serialized);
    }

    internal void Capture(string destination)
    {
        if (IsOperational) Native.Value?.Capture(view, destination);
    }

    internal void Invoke(string action)
    {
        if (IsOperational) Native.Value?.Invoke(view, action);
    }

    internal void Retry()
    {
        if (!CanRetry) return;
        NeedsRetry = false;
        recoveryAttempted = false;
        if (ready.Task.IsFaulted) ready = new(TaskCreationOptions.RunContinuationsAsynchronously);
        StateChanged?.Invoke();
        Interlocked.Increment(ref viewGeneration);
        if (Native.Value?.Reload(view) == 1) StartLoadDeadline();
        else Recover();
    }

    private void StartLoadDeadline()
    {
        StopLoadDeadline();
        int generation = Volatile.Read(ref viewGeneration);
        loadDeadline = DispatcherTimer.RunOnce(() =>
        {
            if (generation == Volatile.Read(ref viewGeneration)) Recover();
        }, TimeSpan.FromSeconds(6));
    }

    private void StopLoadDeadline()
    {
        loadDeadline?.Dispose();
        loadDeadline = null;
    }

    private void Recover()
    {
        StopLoadDeadline();
        IsOperational = false;
        Interlocked.Increment(ref viewGeneration);
        if (!recoveryAttempted && view != IntPtr.Zero)
        {
            recoveryAttempted = true;
            if (Native.Value?.Reload(view) == 1)
            {
                StartLoadDeadline();
                StateChanged?.Invoke();
                return;
            }
        }
        NeedsRetry = true;
        ready.TrySetException(new InvalidOperationException("The Glass workspace could not initialize."));
        StateChanged?.Invoke();
    }

    protected override IPlatformHandle CreateNativeControlCore(IPlatformHandle parent)
    {
        Interlocked.Increment(ref viewGeneration);
        try { view = Native.Value?.Create(Markup.Value, receive, lifecycle) ?? IntPtr.Zero; }
        catch (InvalidDataException) { view = IntPtr.Zero; }
        if (view != IntPtr.Zero)
        {
            StartLoadDeadline();
            return new PlatformHandle(view, "NSView");
        }
        int generation = Volatile.Read(ref viewGeneration);
        Dispatcher.UIThread.Post(() => { if (generation == Volatile.Read(ref viewGeneration)) Recover(); });
        return base.CreateNativeControlCore(parent);
    }

    protected override void DestroyNativeControlCore(IPlatformHandle control)
    {
        Interlocked.Increment(ref viewGeneration);
        StopLoadDeadline();
        IsOperational = false;
        if (view == IntPtr.Zero) base.DestroyNativeControlCore(control);
        else
        {
            Native.Value?.Destroy(view);
            view = IntPtr.Zero;
        }
    }

    internal static string LoadMarkup()
    {
        static string Text(string resource)
        {
            using var stream = Assembly.GetExecutingAssembly().GetManifestResourceStream(resource)
                ?? throw new InvalidOperationException($"Missing Matte Glass resource: {resource}");
            using var reader = new StreamReader(stream);
            return reader.ReadToEnd();
        }

        var theme = Text("PiuLink.Mac.MatteTheme");
        const string rawStart = "r#\"";
        const string rawEnd = "\"#;";
        int start = theme.IndexOf(rawStart, StringComparison.Ordinal) + rawStart.Length;
        int end = theme.LastIndexOf(rawEnd, StringComparison.Ordinal);
        if (start < rawStart.Length || end < start) throw new InvalidDataException("Invalid canonical Matte Glass CSS.");
        var icons = BuildIcons(Text("PiuLink.Mac.MatteIcons"));
        return Text("PiuLink.Mac.MatteWorkspace")
            .Replace("/* PIULINK_CANONICAL_THEME */", theme[start..end], StringComparison.Ordinal)
            .Replace("/* PIULINK_CANONICAL_ICONS */", JsonSerializer.Serialize(icons, JsonOptions), StringComparison.Ordinal);
    }

    private static Dictionary<string, string> BuildIcons(string source)
    {
        var icons = new Dictionary<string, string>(StringComparer.Ordinal);
        foreach (Match icon in Regex.Matches(source,
            @"IconKind::(?<name>\w+)\s*=>\s*rsx!\s*\{(?<body>.*?)(?=IconKind::\w+\s*=>|\z)", RegexOptions.Singleline))
        {
            var body = string.Concat(Regex.Matches(icon.Groups["body"].Value, @"(?<tag>path|line|polyline|polygon|circle|rect)\s*\{(?<attributes>[^}]*)\}")
                .Select(element =>
                {
                    string attributes = string.Concat(Regex.Matches(element.Groups["attributes"].Value, """(?<key>\w+)\s*:\s*"(?<value>[^"]*)["]""")
                        .Select(attribute => $" {attribute.Groups["key"].Value.Replace('_', '-')}=\"{System.Net.WebUtility.HtmlEncode(attribute.Groups["value"].Value)}\""));
                    return $"<{element.Groups["tag"].Value}{attributes}/>";
                }));
            if (body.Length != 0) icons[icon.Groups["name"].Value] = body;
        }

        var mark = Regex.Match(source, @"pub fn PiuLinkMark\b(?<body>.*?)(?=pub fn Icon)", RegexOptions.Singleline).Groups["body"].Value;
        var markPaths = Regex.Matches(mark, """\bd:\s*"(?<value>[^"]*)["]""")
            .Select(item => System.Net.WebUtility.HtmlEncode(item.Groups["value"].Value)).ToArray();
        if (markPaths.Length != 3) throw new InvalidDataException("Invalid canonical PiuLink mark.");
        icons["Mark"] = $$"""<g fill="none" stroke="currentColor" stroke-width="88" stroke-linecap="round" stroke-linejoin="round"><path d="{{markPaths[0]}}"/><path d="{{markPaths[1]}}"/></g><path d="{{markPaths[2]}}" fill="currentColor" stroke="none"/>""";
        return icons;
    }

    private static NativeApi? LoadNative()
    {
        if (!OperatingSystem.IsMacOS()) return null;
        foreach (string directory in new[] { AppContext.BaseDirectory, DesktopPlatform.MacHelpers })
        {
            if (!NativeLibrary.TryLoad(Path.Combine(directory, "PiuLinkMatteWebView.dylib"), out IntPtr library)) continue;
            try
            {
                T Load<T>(string symbol) where T : Delegate =>
                    Marshal.GetDelegateForFunctionPointer<T>(NativeLibrary.GetExport(library, symbol));
                return new(Load<CreateView>("PiuLinkMatteCreateWithLifecycle"), Load<ReloadView>("PiuLinkMatteReload"),
                    Load<WriteView>("PiuLinkMatteSetState"), Load<DestroyView>("PiuLinkMatteDestroy"),
                    Load<WriteView>("PiuLinkMatteCapture"), Load<WriteView>("PiuLinkMatteInvoke"));
            }
            catch (EntryPointNotFoundException) { NativeLibrary.Free(library); }
        }
        return null;
    }

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate void MessageCallback(IntPtr message);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate void LifecycleCallback(ViewEvent kind);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate IntPtr CreateView([MarshalAs(UnmanagedType.LPUTF8Str)] string html, MessageCallback callback, LifecycleCallback lifecycle);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int ReloadView(IntPtr view);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate void WriteView(IntPtr view, [MarshalAs(UnmanagedType.LPUTF8Str)] string value);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate void DestroyView(IntPtr view);
    private enum ViewEvent { Loaded = 1, Presented = 2, Failed = 3 }
    private sealed record NativeApi(CreateView Create, ReloadView Reload, WriteView SetState, DestroyView Destroy, WriteView Capture, WriteView Invoke);
}
