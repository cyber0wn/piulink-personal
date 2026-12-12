using PiuLink.Mac;

internal static class MacHostLoginStartupTests
{
    internal static async Task CheckAsync()
    {
        string root = Path.Combine(Path.GetTempPath(), "piulink-login-test-" + Guid.NewGuid().ToString("N"));
        string settings = Path.Combine(root, "host-login.json");
        MacLoginItemStatus status = MacLoginItemStatus.Off;
        int registrationCount = 0;
        Guid chosen = Guid.NewGuid();
        Guid another = Guid.NewGuid();
        int inventoryReads = 0;
        var started = new List<uint?>();
        var displays = new[] { new MacHostDisplay(40, 1920, 1080, true, 0, 0), new MacHostDisplay(41, 1920, 1080, false, 1920, 0) };
        Task<IReadOnlyList<MacHostDisplay>> ListDisplays()
        {
            inventoryReads++;
            return Task.FromResult<IReadOnlyList<MacHostDisplay>>(displays);
        }
        Task Start(uint? id)
        {
            started.Add(id);
            return Task.CompletedTask;
        }
        MacHostLoginStartup Load(bool mayUnregister = true)
        {
            var result = new MacHostLoginStartup(settings, () => status, enable =>
            {
                registrationCount++;
                if (!enable && !mayUnregister) return false;
                status = enable ? MacLoginItemStatus.NeedsApproval : MacLoginItemStatus.Off;
                return true;
            }, () => throw new InvalidOperationException("Test cannot open System Settings."),
                id => id is 9 or 41 ? chosen : another);
            result.Refresh();
            return result;
        }
        static void Expect(bool success, string scenario)
        {
            if (!success) throw new InvalidOperationException(scenario);
        }
        try
        {
            var app = Load();
            Expect(!app.OpensAtLogin && !app.StartsHost && await app.StartOnceAsync(ListDisplays, Start) is null && inventoryReads == 0 &&
                registrationCount == 0 && !File.Exists(settings), "Host login startup requires an explicit action.");
            Expect(app.SetOpenAtLogin(true) is null && app.OpensAtLogin && app.Status == MacLoginItemStatus.NeedsApproval,
                "PiuLink can register its login item independently.");
            app = Load();
            Expect(await app.StartOnceAsync(ListDisplays, Start) is null && inventoryReads == 0 && started.Count == 0,
                "Opening at login does not automatically enable the host.");
            Expect(app.SetStartHost(true, 9), "The user's preferred display is saved with the host startup setting.");
            app = Load();
            Expect(app.Status == MacLoginItemStatus.NeedsApproval && app.StartsHost,
                "Pending login approval does not change the app-launch preference.");
            Expect(await app.StartOnceAsync(ListDisplays, Start) is null && started.SequenceEqual(new uint?[] { 41 }) &&
                await app.StartOnceAsync(ListDisplays, Start) is null && inventoryReads == 1,
                "The app starts the host once on the same persistent display even if the login item needs approval.");
            app = Load();
            Expect(await app.StartOnceAsync(() => Task.FromResult<IReadOnlyList<MacHostDisplay>>([displays[0]]), Start) is not null &&
                started.Count == 1, "A missing display never falls back to the primary display.");
            app = Load();
            Expect(await app.StartOnceAsync(() => Task.FromResult<IReadOnlyList<MacHostDisplay>>([displays[1], displays[1] with { Id = 9 }]),
                    Start) is not null && started.Count == 1, "Ambiguous persistent display identity prevents starting.");
            status = MacLoginItemStatus.Enabled;
            app = Load(mayUnregister: false);
            Expect(app.SetOpenAtLogin(false) is not null && !app.OpensAtLogin && app.StartsHost &&
                status == MacLoginItemStatus.Enabled, "An unregister failure does not change host startup.");
            Expect(app.SetStartHost(false, null) && await Load().StartOnceAsync(ListDisplays, Start) is null &&
                started.Count == 1, "A stale system login item cannot override the disabled host preference.");

            app = Load();
            Expect(app.SetStartHost(true, null) && await Load().StartOnceAsync(ListDisplays, Start) is null &&
                started.SequenceEqual(new uint?[] { 41, null }), "An explicit automatic selection still follows the primary display.");
            app = Load();
            Expect(await app.StartOnceAsync(() =>
                {
                    Expect(app.SetStartHost(false, null), "The host startup setting can be disabled during discovery.");
                    return ListDisplays();
                }, Start) is null && started.Count == 2, "Disabling while the inventory loads cancels auto-start.");
            File.WriteAllText(settings, """{"Enabled":true,"Display":null}""");
            app = Load();
            Expect(app.OpensAtLogin && app.StartsHost, "An enabled legacy preference keeps both startup behaviors.");
            Expect(app.SetOpenAtLogin(false) is null && status == MacLoginItemStatus.Off &&
                !Load().OpensAtLogin && Load().StartsHost, "Turning off login registration preserves migrated host startup.");
            Console.WriteLine("Mac Host login startup checks passed.");
        }
        finally { if (Directory.Exists(root)) Directory.Delete(root, recursive: true); }
    }
}
