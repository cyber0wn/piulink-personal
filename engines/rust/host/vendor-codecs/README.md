# Windows AMF and Quick Sync codec process

PiuLink launches this standalone FFmpeg build for AMD and Intel encoding. The FFmpeg libraries are shared. Source, build options, upstream notices and the color range patch are distributed alongside the executable. FFmpeg is LGPL 2.1 or later. The Intel dispatcher and AMD public headers are MIT licensed. AMD's full notice also addresses codec standards rights. Hardware drivers are supplied separately by the GPU vendors.

| Input | Upstream revision |
| --- | --- |
| FFmpeg 8.1.2 | [38b88335](https://github.com/FFmpeg/FFmpeg/commit/38b88335f99e76ed89ff3c93f877fdefce736c13) |
| Intel libvpl 2.17.0 | [d77f9195](https://github.com/intel/libvpl/commit/d77f9195cf495b937631607333288fd917ae8939) |
| AMD AMF public headers | [eadd0080](https://github.com/GPUOpen-LibrariesAndSDKs/AMF/commit/eadd00804d5f7e5cd8c85d540073198312870776) |

Use x64 Visual Studio C++ build tools with a Windows SDK, CMake, Ninja, Git, and MSYS2 with GNU make and UCRT64 pkgconf. Run `Build-VendorCodecs.ps1 -MsysRoot C:\msys64 -WorkDirectory C:\build\piulink-vendor` in a new directory. Optional local Git repositories can supply the pinned objects offline. To rebuild the included source, extract `corresponding-source.tar.xz` and run `bash build.sh SOURCE OUTPUT` from an x64 MSVC environment with the tools above on PATH. FFmpeg source includes the upstream AMF full-range fix. The original patch is included for reference.

The second FFmpeg patch identifies localized MSVC compiler banners and emits an ASCII version in the Windows resources. The build uses the fixed FFmpeg revision timestamp for the source archive, deterministic PE linking, and the static Microsoft C/C++ runtime. Only the shared FFmpeg libraries and Intel dispatcher are supplied in this directory. No separate SDK redistributables are required.

The PiuLink build script follows the engine repository's GPL-3.0-only license. The corresponding source archive contains its license text in `Build-recipe-GPL-3.0.txt`. The FFmpeg source and modifications retain the FFmpeg licenses described above.

Pass the resulting `build/runtime` to `Stage-WindowsDevelopmentHost.ps1 -VendorCodecsDirectory` together with the usual Rust binaries and primary FFmpeg. A Rust Host publish or MSI build using `PiuLinkRustEngineDirectory` validates the vendored registrations, LGPL information, corresponding source and raw packet format. Use `Test-IntegratedInstaller.ps1 -RequireVendorCodecs` with the usual installer arguments to inspect the bound MSI. On a machine with neither matching GPU, use `Test-VendorCodecs.ps1 -Directory PAYLOAD -AbsentVendors amf,qsv` to verify both requests fail at vendor discovery. The normal Host capability probe checks for actual encoded packets before selection.

The current executable is independent of the Host and is launched over pipes. Its third-party license grants remain in force for its binaries and corresponding source, including redistribution and modification under the supplied licenses. AMD's notice does not grant patent rights for video standards. See the [FFmpeg licensing information](https://ffmpeg.org/legal.html).
