using System.Net;
using System.Text.Json;
using System.Text.Json.Nodes;
using PiuLink.Diagnostics;

namespace PiuLink.Host.Core.Tests;

internal static class DiagnosticSnapshotTests
{
    internal static async Task Run()
    {
        var directory = Directory.CreateTempSubdirectory();
        try {
            DiagnosticUpload.Initialize(directory.FullName, "windows-host");
            var path = Path.Combine(directory.FullName, "piulink-host-fixture.jsonl");
            string Entry(string code) => JsonSerializer.Serialize(new { ts = DateTimeOffset.UtcNow, @event = code });
            await File.WriteAllTextAsync(path, Entry("app.start"));
            await File.WriteAllTextAsync(Path.Combine(directory.FullName, "diagnostic-crash.json"), "[");
            await File.WriteAllTextAsync(Path.Combine(directory.FullName, "diagnostic-connections.json"), "[null,{}]");
            var report = await DiagnosticUpload.PrepareAsync("fixture");
            var preview = JsonNode.Parse(DiagnosticUpload.Preview(report));
            await File.WriteAllTextAsync(path, Entry("app.error"));
            var receiver = new Receiver();
            using var client = new HttpClient(receiver);
            await DiagnosticUpload.SendPreparedAsync(report, client);
            if (!JsonNode.DeepEquals(preview, receiver.Body) ||
                receiver.Body?["events"]?[0]?["code"]?.GetValue<string>() != "app.start" ||
                (await DiagnosticUpload.PrepareAsync()).GetProperty("events")[0].GetProperty("code").GetString() != "app.error")
                throw new Exception("Diagnostic payload changed after confirmation.");
        } finally {
            directory.Delete(recursive: true);
        }
    }

    private sealed class Receiver : HttpMessageHandler
    {
        internal JsonNode? Body { get; private set; }

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancel)
        {
            Body = JsonNode.Parse(await request.Content!.ReadAsStringAsync(cancel));
            return new HttpResponseMessage(HttpStatusCode.Created) { Content = new StringContent("0123456789abcdefabcd") };
        }
    }
}
