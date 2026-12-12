# Microsoft Store package

The x64 Store edition uses a one-time purchase. Reserve the listing in Partner Center and supply its assigned Identity Name and Publisher when preparing a submission. Microsoft Store manages acquisition, payment, refunds, signing and updates. The edition requires an active non-trial license at application startup. The community Host is built separately.

## Build

Place a complete Windows Rust release runtime in `work/release-run-<host-version>-<android-version>/engine`. The packager selects the unique staged runtime for the Host project version. When several matching runs exist or the runtime is elsewhere, pass `-RustEngineDirectory <directory>`. Use the original release input containing the vendor codec licenses, build records and corresponding-source archive. The installed engine directory contains only the runtime subset.

```powershell
.\Build-StoreMsix.ps1 `
  -IdentityName 'PartnerCenter.Identity.Name' `
  -Publisher 'CN=PARTNER-CENTER-PUBLISHER-ID' `
  -PublisherDisplayName 'ATIPiu Labs'
```

The script uses the installed Windows SDK or restores the pinned SDK BuildTools package. Its default package version is the Host project version with a fourth component of zero. Use `-Version` for an explicit four-part version and `-OutputDirectory` to select the output location.

## Runtime and local validation

The MSIX contains the self-contained WPF Host, native file transfer, Rust streaming worker and service, and video/audio codecs. It declares the `PiuLinkRustStream` system service and scoped streaming, display and file-transfer firewall ports. The Store edition supports LAN, a user's own Tailscale installation and manually entered addresses on those networks. Public invitation registration, browser access and the associated UDP helpers are excluded. Optional virtual-device drivers and the MSI's Windows Share bridge use separate distribution.

The packaging output is unsigned. Use a placeholder identity only for local MakeAppx pack/unpack checks. Running the unpacked WPF executable with `--store-license-status` returns 3 when Store identity or an active non-trial license is unavailable. A signed Store flight under an account that owns the app is required to validate the successful purchase path. Submit only with the assigned identity and the required approvals for packaged system services.
