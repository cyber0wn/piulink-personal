using System;
using System.Collections.Generic;
using System.IO;
using System.Globalization;
using System.Linq;
using System.Security.Cryptography;
using Microsoft.Win32;
using System.Net.Http;
using System.Net.Http.Headers;
using System.Text.Json;
using System.Threading;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Automation;
using Button = System.Windows.Controls.Button;
using Control = System.Windows.Controls.Control;

namespace PiuLink.Desktop;

public sealed class Announcements : StackPanel
{
    private static readonly Uri Feed = new("https://atipiu.github.io/PiuLink-Community/announcements.json");
    private static readonly HttpClient Http = new(new HttpClientHandler { AllowAutoRedirect = false, UseCookies = false });
    private DateTimeOffset _lastAttempt;
    private Window? _window;
    private readonly HashSet<string> _dismissed = new();
    private string[] _visibleIds = [];
    private const string Preferences = @"HKEY_CURRENT_USER\Software\ATIPiu Labs\PiuLink";
    private const string PreferenceName = "DismissedAnnouncements";

    private void ReadDismissals()
    {
        try
        {
            if (Registry.GetValue(Preferences, PreferenceName, null) is string[] saved)
                _dismissed.UnionWith(saved);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or System.Security.SecurityException) { }
    }

    public Announcements()
    {
        Visibility = Visibility.Collapsed;
        Loaded += (_, _) =>
        {
            _window = Window.GetWindow(this);
            if (_window is not null) _window.Activated += WindowActivated;
            Refresh();
        };
        Unloaded += (_, _) =>
        {
            if (_window is not null) _window.Activated -= WindowActivated;
            _window = null;
        };
    }

    private void WindowActivated(object? sender, EventArgs args) => Refresh();

    private async void Refresh()
    {
        if (DateTimeOffset.UtcNow - _lastAttempt < TimeSpan.FromMinutes(1)) return;
        _lastAttempt = DateTimeOffset.UtcNow;
        try
        {
            using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(5));
            using var request = new HttpRequestMessage(HttpMethod.Get, Feed);
            request.Headers.CacheControl = new CacheControlHeaderValue { NoCache = true };
            using var response = await Http.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, deadline.Token);
            if (!response.IsSuccessStatusCode) return;
            await using var stream = await response.Content.ReadAsStreamAsync(deadline.Token);
            var bytes = new byte[16_385];
            var size = await stream.ReadAtLeastAsync(bytes, bytes.Length, false, deadline.Token);
            if (size == bytes.Length) return;
            using var data = JsonDocument.Parse(bytes.AsMemory(0, size));
            var items = ReadItems(data.RootElement);
            if (items is null || !IsLoaded) return;
            Render(items);
        }
        catch (Exception error) when (error is HttpRequestException or IOException or OperationCanceledException or JsonException)
        {
        }
    }

    private static string ContentId(string title, string body)
    {
        var bytes = JsonSerializer.SerializeToUtf8Bytes(new[] { title, body });
        return Convert.ToHexString(SHA256.HashData(bytes));
    }

    private void Render(List<(string Title, string Body)> items)
    {
        ReadDismissals();
        var visible = items.Select(item => (item.Title, item.Body, Id: ContentId(item.Title, item.Body)))
            .Where(item => !_dismissed.Contains(item.Id)).DistinctBy(item => item.Id).ToArray();
        var ids = visible.Select(item => item.Id).ToArray();
        if (_visibleIds.SequenceEqual(ids)) return;
        _visibleIds = ids;
        Children.Clear();
        Visibility = visible.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        bool chinese = CultureInfo.CurrentUICulture.TwoLetterISOLanguageName == "zh";
        foreach (var item in visible)
        {
            var body = new TextBlock { Text = item.Body, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(10, 4, 16, 8) };
            body.SetResourceReference(TextBlock.ForegroundProperty, "MutedBrush");
            var row = new DockPanel();
            var closeLabel = chinese ? "关闭这条公告" : "Dismiss this announcement";
            var close = new Button { Content = "×", ToolTip = closeLabel, VerticalAlignment = VerticalAlignment.Center };
            close.SetResourceReference(StyleProperty, "IconButtonStyle");
            AutomationProperties.SetName(close, closeLabel);
            DockPanel.SetDock(close, Dock.Right);
            row.Children.Add(close);
            var heading = new TextBlock { Text = item.Title, TextWrapping = TextWrapping.Wrap };
            heading.SetResourceReference(TextBlock.ForegroundProperty, "TextBrush");
            var expander = new Expander { Header = heading, Content = body, VerticalAlignment = VerticalAlignment.Center,
                HorizontalContentAlignment = System.Windows.HorizontalAlignment.Stretch };
            expander.SetResourceReference(Control.ForegroundProperty, "TextBrush");
            AutomationProperties.SetName(expander, (chinese ? "公告，" : "Announcement, ") + item.Title);
            row.Children.Add(expander);
            close.Click += (_, _) =>
            {
                ReadDismissals();
                _dismissed.Add(item.Id);
                try { Registry.SetValue(Preferences, PreferenceName, _dismissed.TakeLast(96).ToArray(), RegistryValueKind.MultiString); }
                catch (Exception e) when (e is IOException or UnauthorizedAccessException or System.Security.SecurityException) { }
                Render(items);
            };
            Children.Add(row);
        }
    }

    private static List<(string Title, string Body)>? ReadItems(JsonElement root)
    {
        if (root.ValueKind != JsonValueKind.Object ||
            !root.TryGetProperty("version", out var version) || version.ValueKind != JsonValueKind.Number ||
            !version.TryGetInt32(out var schema) || schema != 1 ||
            !root.TryGetProperty("items", out var items) || items.ValueKind != JsonValueKind.Array) return null;
        var result = new List<(string, string)>();
        int checkedItems = 0;
        foreach (var item in items.EnumerateArray())
        {
            if (++checkedItems > 3) break;
            if (item.ValueKind != JsonValueKind.Object ||
                !item.TryGetProperty("title", out var title) || title.ValueKind != JsonValueKind.String ||
                !item.TryGetProperty("body", out var body) || body.ValueKind != JsonValueKind.String) continue;
            var heading = title.GetString()!;
            var message = body.GetString()!;
            if (heading.Length <= 100 && message.Length <= 600 &&
                !string.IsNullOrWhiteSpace(heading) && !string.IsNullOrWhiteSpace(message))
                result.Add((heading, message));
        }
        return result;
    }
}
