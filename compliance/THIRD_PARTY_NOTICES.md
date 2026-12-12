# Third-party components

Windows Rust Host editions with `engine/codecs/ffmpeg.exe` include FFmpeg under LGPL 2.1 or later, the Intel libvpl dispatcher and AMD AMF public headers. The installed `engine/codecs` directory contains their license texts, build notice and corresponding source archive. The [vendor codec build instructions](../engines/rust/host/vendor-codecs/README.md) identify the exact upstream versions and patches.

The Windows Host and Windows Client run pure-Rust streaming engines ([Host](../engines/rust/host/README.md) and [Windows Client](../apps/windows-client/README.md)). Android and iOS derivatives retain the respective Moonlight licenses; Android also retains the Skylark notice and links the pure-Rust `libmoonlight-core.so` crate.

Direct transport module versions and third-party texts are under [engines/rust/tunnel](../engines/rust/tunnel/README.md). The microphone driver patch carries its own license under [the driver sources](../apps/windows-host/audio-driver). These notes identify components; corresponding source and dependency notices for a distributed binary must match its release exactly.

The Gradle wrapper is distributed with the [Gradle 8.13 license and notices](../licenses/Gradle-8.13.txt).
