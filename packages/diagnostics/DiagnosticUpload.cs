using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Net.Http;
using System.Reflection;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using System.Text.RegularExpressions;

namespace PiuLink.Diagnostics;

internal static class DiagnosticUpload
{
    private const string Endpoint = "https://atipiu.org:8443/piulink/v1/diagnostics";
    private static readonly HttpClient Http = new(new HttpClientHandler { AllowAutoRedirect = false, UseCookies = false })
        { Timeout = TimeSpan.FromSeconds(18) };
    private static readonly Regex Symbol = new(@"^[A-Za-z_$][A-Za-z0-9_.$]{0,158}$");
    private static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web)
        { DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull };
    private static readonly Lazy<HashSet<string>> Codes = new(() => {
        using var stream = typeof(DiagnosticUpload).Assembly.GetManifestResourceStream("PiuLink.DiagnosticEvents")!;
        using var reader = new StreamReader(stream);
        return reader.ReadToEnd().Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries).ToHashSet(StringComparer.Ordinal);
    });
    private static readonly string Version = typeof(DiagnosticUpload).Assembly.GetName().Version!.ToString(3);
    private sealed record Event(long Time, string Code, string? Symbol = null, int? Value = null, string? Build = null, string? Reason = null,
        int? Port = null, int? ElapsedMs = null, int? Status = null);
    private static string directory = "", platform = "";
    private const string CrashName = "diagnostic-crash.json";

    public static void Initialize(string logDirectory, string app)
    {
        directory = logDirectory;
        platform = app;
        AppDomain.CurrentDomain.UnhandledException += (_, args) => {
            if (args.ExceptionObject is Exception error) Capture(error);
        };
    }

    public static void Capture(Exception error)
    {
        try {
            long time = DateTimeOffset.UtcNow.ToUnixTimeSeconds();
            var events = new List<Event>();
            for (Exception? cause = error; cause != null && events.Count < 20; cause = cause.InnerException) {
                string? name = cause.GetType().FullName;
                events.Add(new(time, "crash.exception", name != null && Symbol.IsMatch(name) ? name : null, Build: Version));
                foreach (var frame in new StackTrace(cause, true).GetFrames().Take(10)) {
                    var method = frame.GetMethod();
                    var site = method?.DeclaringType?.FullName + "." + method?.Name;
                    site = site.Replace('+', '.').Replace('<', '_').Replace('>', '_');
                    if (Symbol.IsMatch(site)) events.Add(new(time, "crash.frame", site, frame.GetFileLineNumber()));
                }
            }
            Directory.CreateDirectory(directory);
            var file = Path.Combine(directory, CrashName);
            var temp = file + "." + Environment.ProcessId + ".tmp";
            lock (Json) {
                File.WriteAllText(temp, JsonSerializer.Serialize(events, Json));
                File.Move(temp, file, true);
            }
        } catch { /* The application's original exception handling must still run. */ }
    }

    private const string Connections = "diagnostic-connections.json";

    public static void ConnectionFailure(string stage, Exception? error = null, int? value = null, string? reason = null,
        int? port = null, TimeSpan? elapsed = null)
    {
        string code = "connect." + stage;
        if (directory.Length == 0 || !Codes.Value.Contains(code)) return;
        reason = IsConnectionReason(reason) ? reason : null;
        int? status = null;
        bool transportFailure = false;
        for (var cause = error; cause != null; cause = cause.InnerException) {
            if (cause is HttpRequestException http) {
                transportFailure = true;
                if (http.StatusCode is { } codeValue && (int)codeValue is >= 100 and <= 599)
                    status ??= (int)codeValue;
            }
            reason ??= cause switch {
                TimeoutException or OperationCanceledException => "timeout",
                System.Security.Authentication.AuthenticationException => "tls",
                System.Net.Sockets.SocketException socket => socket.SocketErrorCode switch {
                    System.Net.Sockets.SocketError.TimedOut => "timeout",
                    System.Net.Sockets.SocketError.HostNotFound => "dns",
                    System.Net.Sockets.SocketError.ConnectionRefused => "refused",
                    _ => "unreachable" },
                FormatException or ArgumentException => "invalid",
                InvalidDataException or JsonException => "protocol",
                HttpRequestException { StatusCode: System.Net.HttpStatusCode.NotFound } => "offline",
                HttpRequestException { StatusCode: System.Net.HttpStatusCode.Unauthorized or System.Net.HttpStatusCode.Forbidden } => "rejected",
                HttpRequestException { StatusCode: System.Net.HttpStatusCode.RequestTimeout or System.Net.HttpStatusCode.GatewayTimeout } => "timeout",
                HttpRequestException { StatusCode: not null } => "protocol",
                HttpRequestException { HttpRequestError: HttpRequestError.NameResolutionError } => "dns",
                HttpRequestException { HttpRequestError: HttpRequestError.SecureConnectionError } => "tls",
                _ => null };
        }
        reason ??= transportFailure ? "unreachable" : "unknown";
        int? elapsedMs = elapsed.HasValue ? (int)Math.Clamp(elapsed.Value.TotalMilliseconds, 0, 86400000) : null;
        port = port is > 0 and <= 65535 ? port : null;
        try {
            lock (Json) {
                Directory.CreateDirectory(directory);
                var file = Path.Combine(directory, Connections);
                var rows = SavedConnections(file);
                long time = DateTimeOffset.UtcNow.ToUnixTimeSeconds();
                var last = rows.LastOrDefault();
                if (last?.Code == code && last.Reason == reason && last.Value == value && last.Port == port &&
                    last.Status == status && time - last.Time is >= 0 and < 60) return;
                rows.Add(new(time, code, Value: value, Reason: reason, Port: port, ElapsedMs: elapsedMs, Status: status));
                var pending = file + "." + Environment.ProcessId + ".tmp";
                File.WriteAllText(pending, JsonSerializer.Serialize(rows.TakeLast(8), Json));
                File.Move(pending, file, true);
            }
        } catch { /* A diagnostic failure must not interrupt a connection attempt. */ }
    }

    private static bool IsConnectionReason(string? reason) =>
        reason is "timeout" or "tls" or "dns" or "refused" or "offline" or "unreachable"
            or "unknown" or "invalid" or "protocol" or "rejected";

    private static List<Event> SavedConnections(string file)
    {
        var info = new FileInfo(file);
        if (!info.Exists || info.LinkTarget != null || info.Length > 4096) return [];
        try {
            var stored = JsonSerializer.Deserialize<List<Event>>(File.ReadAllText(file), Json) ?? [];
            return stored.Where(e => e?.Code != null && e.Code.StartsWith("connect.", StringComparison.Ordinal) && Codes.Value.Contains(e.Code)
                && IsConnectionReason(e.Reason))
                .TakeLast(8).Select(e => new Event(e.Time, e.Code, Value: e.Value, Reason: e.Reason,
                    Port: e.Port is > 0 and <= 65535 ? e.Port : null,
                    ElapsedMs: e.ElapsedMs is >= 0 and <= 86400000 ? e.ElapsedMs : null,
                    Status: e.Status is >= 100 and <= 599 ? e.Status : null)).ToList();
        } catch (JsonException) { return []; }
    }

    private static Event? Project(string line, bool plain)
    {
        if (plain) {
            var space = line.IndexOf(' ');
            if (space < 1 || !DateTimeOffset.TryParse(line[..space], out var stamp)) return null;
            var message = line[(space + 1)..];
            var code = message.StartsWith("Operation failed: ", StringComparison.Ordinal) ||
                       message.StartsWith("Could not save stream preferences: ", StringComparison.Ordinal) ? "app.error" :
                       message.EndsWith(" client started", StringComparison.Ordinal) ? "app.start" : null;
            return code == null ? null : new(stamp.ToUnixTimeSeconds(), code);
        }
        try {
            using var doc = JsonDocument.Parse(line);
            var root = doc.RootElement;
            if (root.ValueKind != JsonValueKind.Object || !root.TryGetProperty("ts", out var ts) ||
                ts.ValueKind != JsonValueKind.String || !ts.TryGetDateTimeOffset(out var date) ||
                !root.TryGetProperty("event", out var id) || id.ValueKind != JsonValueKind.String) return null;
            var code = id.GetString()!;
            return new(date.ToUnixTimeSeconds(), Codes.Value.Contains(code) ? code : "app.event");
        } catch (JsonException) { return null; }
    }

    private static List<Event> Collect()
    {
        var recent = new Queue<Event>();
        bool plain = platform is "macos-client" or "linux-client";
        var pattern = plain ? "piulink-*.log" : platform.EndsWith("-host", StringComparison.Ordinal) ? "piulink-host-*.jsonl" : "piulink-client-*.jsonl";
        if (!Directory.Exists(directory)) return [];
        foreach (var file in new DirectoryInfo(directory).EnumerateFiles(pattern)
                     .Where(f => f.LinkTarget == null).OrderBy(f => f.LastWriteTimeUtc).TakeLast(2)) {
            using var data = new FileStream(file.FullName, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            // Snapshot a bounded tail even when the log writer is still appending.
            var tail = new byte[(int)Math.Min(65536L, data.Length)];
            var start = data.Length - tail.Length;
            data.Position = start;
            int length = data.ReadAtLeast(tail, tail.Length, throwOnEndOfStream: false);
            foreach (var line in Encoding.UTF8.GetString(tail, 0, length).Split('\n').Skip(start > 0 ? 1 : 0)) {
                var item = Project(line.TrimStart('\uFEFF'), plain);
                if (item == null) continue;
                if (recent.Count == 20) recent.Dequeue();
                recent.Enqueue(item);
            }
        }
        var events = recent.ToList();
        events.AddRange(SavedConnections(Path.Combine(directory, Connections)));
        var crash = new FileInfo(Path.Combine(directory, CrashName));
        if (crash.Exists && crash.LinkTarget == null && crash.Length <= 24000) {
            try {
                var saved = JsonSerializer.Deserialize<List<Event>>(File.ReadAllText(crash.FullName), Json);
                if (saved != null) events.AddRange(saved.Where(e => e?.Code is "crash.exception" or "crash.frame"
                    && (e.Symbol == null || Symbol.IsMatch(e.Symbol))
                    && (e.Build == null || Regex.IsMatch(e.Build, @"^\d{1,4}\.\d{1,4}\.\d{1,5}$")))
                    .Take(40).Select(e => new Event(e.Time, e.Code, e.Symbol, e.Value, e.Build)));
            } catch (JsonException) { /* Keep other valid events when crash data is incomplete. */ }
        }
        return events;
    }

    internal const int MaxDescriptionLength = 500;

    internal static string CollectDeviceSummary()
    {
        var parts = new List<string>
        {
            $"{Environment.OSVersion.Version} {System.Runtime.InteropServices.RuntimeInformation.OSArchitecture}",
            $"{Environment.ProcessorCount}C"
        };
        if (OperatingSystem.IsWindows())
        {
            try
            {
                using var key = Microsoft.Win32.Registry.LocalMachine.OpenSubKey(
                    @"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}");
                if (key is not null)
                {
                    var gpus = new List<string>();
                    foreach (var sub in key.GetSubKeyNames().Where(n => n.Length == 4 && n.All(char.IsDigit)).Take(4))
                    {
                        using var card = key.OpenSubKey(sub);
                        var name = (card?.GetValue("DriverDesc") as string)?.Trim();
                        if (!string.IsNullOrEmpty(name) && !gpus.Contains(name, StringComparer.OrdinalIgnoreCase))
                            gpus.Add(name);
                    }
                    if (gpus.Count > 0) parts.Add("GPU:" + string.Join("/", gpus.Take(2)));
                }
            }
            catch { /* Best-effort hardware summary only. */ }
        }
        var raw = "[env: " + string.Join(" | ", parts) + "]";
        var clean = new string(raw.Where(c => !char.IsControl(c)).ToArray());
        return clean.Length <= 140 ? clean : clean[..140];
    }

    internal static string AttachDeviceSummary(string? userDescription)
    {
        var env = CollectDeviceSummary();
        if (string.IsNullOrWhiteSpace(userDescription)) return env;
        var budget = MaxDescriptionLength - env.Length - 1;
        if (budget <= 0) return env;
        var trimmed = userDescription.Length <= budget ? userDescription : userDescription[..budget];
        return trimmed + "\n" + env;
    }

    internal static string SanitizeDescription(string? input)
    {
        if (string.IsNullOrWhiteSpace(input)) return string.Empty;
        var text = input.ReplaceLineEndings("\n");
        text = Regex.Replace(text, @"(?:piulink|https?)://\S+", "[url]", RegexOptions.IgnoreCase);
        text = Regex.Replace(text, @"(?:[A-Za-z]:[/\\]Users[/\\][^\s""']+|/(?:Users|home)/[^\s""']+)", "[path]", RegexOptions.IgnoreCase);
        text = Regex.Replace(text, @"(?:\b(?:password|passwd|secret|token|pin)\b\s*[:=]\s*\S+)", "[redacted]", RegexOptions.IgnoreCase);
        text = Regex.Replace(text, @"\[[0-9a-fA-F:]+\](?::\d+)?", "[ip]");
        text = Regex.Replace(text, @"\b\d{1,3}(?:\.\d{1,3}){3}(?::\d{1,5})?\b", "[ip]");
        return text.Trim();
    }

    internal static async Task<JsonElement> PrepareAsync(string? description = null)
    {
        var cleaned = SanitizeDescription(description);
        if (cleaned.Length > MaxDescriptionLength ||
            cleaned.Any(c => char.IsControl(c) && c is not ('\n' or '\t')))
            throw new ArgumentException("请将问题描述控制在 500 字以内，并删除不可显示的控制字符。");
        var finalDescription = AttachDeviceSummary(string.IsNullOrEmpty(cleaned) ? null : cleaned);
        var events = await Task.Run(Collect).ConfigureAwait(false);
        return JsonSerializer.SerializeToElement(new { schema = 1, platform, version = Version, description = finalDescription, events }, Json);
    }

    internal static string Preview(JsonElement report) =>
        JsonSerializer.Serialize(report, new JsonSerializerOptions(Json) { WriteIndented = true });

    public static async Task<string> SendAsync(string? description = null) =>
        await SendPreparedAsync(await PrepareAsync(description).ConfigureAwait(false)).ConfigureAwait(false);

    internal static async Task<string> SendPreparedAsync(JsonElement report, HttpClient? http = null)
    {
        if (report.GetProperty("events").GetArrayLength() == 0) throw new InvalidOperationException("没有可上传的诊断记录。");
        var payload = JsonSerializer.SerializeToUtf8Bytes(report, Json);
        if (payload.Length > 16384) throw new IOException("摘要超出上传大小限制。");
        using var body = new ByteArrayContent(payload);
        body.Headers.ContentType = new System.Net.Http.Headers.MediaTypeHeaderValue("application/json");
        using var response = await (http ?? Http).PostAsync(Endpoint, body).ConfigureAwait(false);
        if ((int)response.StatusCode == 429) throw new IOException("提交过于频繁，请稍后重试。");
        if ((int)response.StatusCode != 201) throw new IOException("服务器未确认接收，请稍后重试。");
        var id = await response.Content.ReadAsStringAsync().ConfigureAwait(false);
        if (!Regex.IsMatch(id, "^[a-f0-9]{20}\\z")) throw new IOException("服务器回执无效。");
        return id;
    }
}
