# Windows x64 vendor codec packaging validation

On 2026-12-01, two independent build directories using MSVC 19.44.35228 produced identical SHA-256 hashes for all 14 payload files, including the corresponding source. The FFmpeg executable and eight DLLs had no embedded reference to either build workspace. The payload was 35,185,889 bytes, including 30,083,562 bytes of source.

| Artifact | SHA-256 |
| --- | --- |
| Standalone AMD/Intel FFmpeg worker | `5c53f225118ced3d1c24c0b44be7cd3b29b8bde4c25822f918f3c976178e00fa` |
| Corresponding source archive | `07b5af4800a62b72cc5e1dc3d4157d81ca39d263bb4fe3b020b17211ccc0746f` |
| Internal QA Host MSI | `49a6f43a751e9edcecb9bf8f43fb75c195b718fa8a7ea58e57558aa669141183` |

A clean source export with the production changes through `dc34ea1` staged the three Rust programs and codecs through `Stage-WindowsDevelopmentHost.ps1`. The ordinary WiX project built the offline Host MSI with the repository's 0.2.224 project version. Verification read the MSI component directories and found every vendor file under `engine/codecs/vendor`. The packaged Host assembly contained the production activation URL. The staged ShareTarget MSIX had a valid signature. An independent MSBuild invocation without the vendor directory rejected the Rust payload. No installer was executed.

With a system-only PATH the worker registered AVC, HEVC and AV1 for AMF and Quick Sync. Two synthetic NV12 frames through the production packet metadata format emitted two 13,824-byte records and an output of 27,648 bytes. Two explicit D3D11 requests on the RTX 5090 D reported the missing AMD (0x1002) and Intel (0x8086) adapters and emitted no bitstream. With each vendor configured as the preferred backend, ordinary Host capability selection chose NVENC. When the fixture limited selection to AMD, Intel and software, both preferences selected software. These probes used offscreen frames.

Repeat the staged fallback test by pointing `PIULINK_FFMPEG` at the staged primary `codecs/ffmpeg.exe` and running `cargo test --manifest-path engines/rust/host/Cargo.toml --bin piulink-stream-host staged_vendor_probes_fall_back -- --ignored --nocapture` on a machine without either requested GPU. See [the build and packaging commands](README.md). Real desktop encoding on AMD and Intel hardware remains pending.
