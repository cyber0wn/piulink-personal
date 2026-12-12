using PiuLink.Mac;
using PiuLink.Rendezvous;

internal static class MacHostInviteQrTests
{
    internal static void Check()
    {
        string[] addresses = ["10.0.0.4", "192.168.1.8"];
        if (MainWindow.ChooseDirectInviteAddress(addresses, null, ["192.168.1.8"]) != "192.168.1.8" ||
            MainWindow.ChooseDirectInviteAddress(addresses, "10.0.0.4", ["192.168.1.8"]) != "10.0.0.4" ||
            MainWindow.ChooseDirectInviteAddress(addresses, "10.0.0.99", []) != "10.0.0.4" ||
            MainWindow.ChooseDirectInviteAddress([], "10.0.0.4", ["10.0.0.4"]) is not null)
            throw new InvalidOperationException("Direct invitations must select a currently advertised address and preserve a valid selection.");
        Console.WriteLine("PASS Host invite selects the live local address and preserves a valid manual selection");

        const long now = 2000;
        var active = new MacHostInvitation(Guid.NewGuid(), Guid.NewGuid(), new string('A', 64),
            ["192.168.1.8"], now + 120, null, "direct");
        var link = new HostInvite(new string('b', 64), active.HostId, HostKey: active.HostFingerprint,
            AccessSecret: new string('C', 64), LocalHints: active.Addresses[0]);
        var created = (active.Id, link);
        var external = active with { Mode = "p2p" };

        if (MainWindow.VisibleHostInviteQr(true, active, created, false, now) != link ||
            MainWindow.VisibleHostInviteQr(true, external, created, true, now) != link ||
            MainWindow.VisibleHostInviteQr(true, external, created, false, now) is not null ||
            MainWindow.VisibleHostInviteQr(false, active, created, true, now) is not null ||
            MainWindow.VisibleHostInviteQr(true, null, created, true, now) is not null ||
            MainWindow.VisibleHostInviteQr(true, active with { Id = Guid.NewGuid() }, created, true, now) is not null ||
            MainWindow.VisibleHostInviteQr(true, active, null, true, now) is not null ||
            MainWindow.VisibleHostInviteQr(true, active, created, true, active.ExpiresAtUnixSeconds) is not null)
            throw new InvalidOperationException("Only a current, locally created, usable invitation can show its QR code.");

        var generated = active with
        {
            ExpiresAtUnixSeconds = DateTimeOffset.UtcNow.AddMinutes(2).ToUnixTimeSeconds(),
            Secret = link.AccessSecret,
        };
        foreach (int port in new[] { 48989, 47989, 45691 })
        {
            var issued = (generated with { HttpPort = port }).CreateLink(active.Addresses[0]);
            string hint = port == 45691 ? "192.168.1.8:45691" : "192.168.1.8";
            if (HostInvite.Parse(issued.Link) is not { } parsed || parsed.LocalHints != hint ||
                parsed.HostId != active.HostId || parsed.HostKey != link.HostKey || parsed.AccessSecret != link.AccessSecret ||
                parsed.IsDirectOnly != (port == 45691))
                throw new InvalidOperationException("A direct QR must preserve the issued endpoint and protected Host identity.");
        }
        Console.WriteLine("PASS Host QR links preserve the issued custom endpoint and existing standard-port format");

        byte[] png = MainWindow.EncodeHostInviteQr(link);
        if (!png.AsSpan().StartsWith(new byte[] { 137, 80, 78, 71, 13, 10, 26, 10 }) ||
            !png.AsSpan(16, 4).SequenceEqual(png.AsSpan(20, 4)) ||
            png.AsSpan().SequenceEqual(MainWindow.EncodeHostInviteQr(link with { AccessSecret = new string('D', 64) })))
            throw new InvalidOperationException("The locally encoded PNG must be square and encode the invitation payload.");
        Console.WriteLine("PASS Host invitation QR lifecycle and local PNG encoding");
    }
}
