using PiuLink.Host.Core.Diagnostics;
using PiuLink.Host.Core.Models;
using PiuLink.Host.Core.Tailscale;

namespace PiuLink.Host.Core.Tests;

internal static class TailscaleResilienceTests
{
    public static async Task RunAsync()
    {
        await TestProbeRetriesTransientNonJsonAndRecovers();
        await TestProbeHandlesPersistentNonJsonAndNullSelf();
        await TestParsePreferencesTolerantJsonAndLegacyText();
        await TestGetPreferencesInvalidOutputIncludesReadableDetail();
    }

    private static async Task TestProbeRetriesTransientNonJsonAndRecovers()
    {
        const string validJson = "{\"BackendState\":\"Running\",\"TailscaleIPs\":[\"100.64.0.42\"],\"Self\":{\"HostName\":\"workstation\"}}";
        var runner = new TestSequenceRunner(
            new ProcessResult(0, "{", string.Empty, false),
            new ProcessResult(1, string.Empty, "tailscaled starting", false),
            new ProcessResult(0, validJson, string.Empty, false));
        var probe = new TailscaleProbe(runner, () => "tailscale.exe");

        var result = await probe.CheckAsync();

        AssertEqual(ComponentState.Ready, result.Health.State);
        AssertEqual("100.64.0.42", result.IpAddress);
        AssertEqual("workstation", result.DeviceName);
        AssertEqual(3, runner.Calls.Count);
    }

    private static async Task TestProbeHandlesPersistentNonJsonAndNullSelf()
    {
        var nonJsonRunner = new TestSequenceRunner(
            new ProcessResult(0, "tailscaled not ready", string.Empty, false),
            new ProcessResult(0, string.Empty, string.Empty, false),
            new ProcessResult(0, "still starting", string.Empty, false));
        var nonJsonProbe = new TailscaleProbe(nonJsonRunner, () => "tailscale.exe");

        var nonJsonResult = await nonJsonProbe.CheckAsync();
        AssertEqual(ComponentState.NeedsAttention, nonJsonResult.Health.State);
        AssertEqual("Status output was not valid JSON", nonJsonResult.Health.Summary);
        AssertEqual("still starting", nonJsonResult.Health.Detail);
        AssertEqual(3, nonJsonRunner.Calls.Count);

        const string nullSelfJson = "{\"BackendState\":\"Running\",\"TailscaleIPs\":[\"100.64.0.99\"],\"Self\":null}";
        var nullSelfProbe = new TailscaleProbe(
            new TestSequenceRunner(new ProcessResult(0, nullSelfJson, string.Empty, false)),
            () => "tailscale.exe");
        var nullSelfResult = await nullSelfProbe.CheckAsync();
        AssertEqual(ComponentState.Ready, nullSelfResult.Health.State);
        AssertEqual("100.64.0.99", nullSelfResult.IpAddress);
        AssertEqual(null, nullSelfResult.DeviceName);
    }

    private static Task TestParsePreferencesTolerantJsonAndLegacyText()
    {
        const string tolerantJson = """
            // diagnostic header
            {
              "routeAll": true,
              "CorpDNS": "true",
              "ShieldsUp": false,
              "RunSSH": true,
              "RunWebClient": false,
              "WantRunning": true,
              "AutoUpdate": true,
              "UnknownExtraField": { "nested": [1, 2, 3] },
            }
            """;
        var parsedJson = TailscaleControlService.ParsePreferences(tolerantJson);
        AssertEqual(true, parsedJson is not null);
        AssertEqual(true, parsedJson!.AcceptRoutes);
        AssertEqual(true, parsedJson.AcceptDns);
        AssertEqual(false, parsedJson.ShieldsUp);
        AssertEqual(true, parsedJson.RunSsh);
        AssertEqual(false, parsedJson.RunWebClient);
        AssertEqual(true, parsedJson.AutoUpdate);
        AssertEqual(true, parsedJson.WantRunning);

        const string legacyText = """
            ControlURL: https://controlplane.tailscale.com
            RouteAll: true
            CorpDNS: false
            ShieldsUp: true
            RunSSH=false
            RunWebClient=true
            AutoUpdate: {Check:true Apply:true}
            WantRunning: true
            """;
        var parsedLegacy = TailscaleControlService.ParsePreferences(legacyText);
        AssertEqual(true, parsedLegacy is not null);
        AssertEqual(true, parsedLegacy!.AcceptRoutes);
        AssertEqual(false, parsedLegacy.AcceptDns);
        AssertEqual(true, parsedLegacy.ShieldsUp);
        AssertEqual(false, parsedLegacy.RunSsh);
        AssertEqual(true, parsedLegacy.RunWebClient);
        AssertEqual(true, parsedLegacy.AutoUpdate);
        AssertEqual(true, parsedLegacy.WantRunning);

        AssertEqual(null, TailscaleControlService.ParsePreferences("not valid prefs output"));
        return Task.CompletedTask;
    }

    private static async Task TestGetPreferencesInvalidOutputIncludesReadableDetail()
    {
        var runner = new TestSequenceRunner(
            new ProcessResult(0, "legacy daemon error: unsupported", string.Empty, false));
        var service = new TailscaleControlService(runner, () => "tailscale.exe");

        InvalidDataException? caught = null;
        try
        {
            await service.GetPreferencesAsync();
        }
        catch (InvalidDataException exception)
        {
            caught = exception;
        }

        AssertEqual(true, caught is not null);
        AssertEqual(true, caught!.Message.Contains("legacy daemon error: unsupported", StringComparison.Ordinal));
    }

    private static void AssertEqual<T>(T expected, T actual)
    {
        if (!EqualityComparer<T>.Default.Equals(expected, actual))
        {
            throw new InvalidOperationException($"Expected '{expected}', got '{actual}'.");
        }
    }

    private sealed class TestSequenceRunner(params ProcessResult[] results) : IProcessRunner
    {
        private readonly Queue<ProcessResult> _results = new(results);

        public List<string> Calls { get; } = [];

        public Task<ProcessResult> RunAsync(
            string fileName,
            IReadOnlyList<string> arguments,
            TimeSpan timeout,
            CancellationToken cancellationToken = default)
        {
            Calls.Add(string.Join(' ', arguments));
            if (_results.Count == 0)
            {
                throw new InvalidOperationException("No queued process result remains.");
            }

            return Task.FromResult(_results.Dequeue());
        }
    }
}
