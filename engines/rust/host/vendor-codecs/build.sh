#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Run in MSYS2 bash with the x64 MSVC developer environment inherited.
set -euo pipefail
src=$(cd "$1" && pwd -P)
mkdir -p "$2"
out=$(cd "$2" && pwd -P)
case "$out/" in "$src/"*) echo "Place the build directory outside the source." >&2; exit 2;; esac
vpl="$out/vpl"
win() { cygpath -am "$1"; }
export SOURCE_DATE_EPOCH=1781663615

cmake -S "$(win "$src/libvpl")" -B "$(win "$out/vpl-build")" -G Ninja \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_C_COMPILER=cl.exe -DCMAKE_CXX_COMPILER=cl.exe \
    -DCMAKE_SHARED_LINKER_FLAGS=-Brepro \
    -DCMAKE_INSTALL_PREFIX="$(win "$vpl")" -DBUILD_SHARED_LIBS=ON \
    -DCMAKE_POLICY_DEFAULT_CMP0091=NEW -DUSE_MSVC_STATIC_RUNTIME=ON \
    -DBUILD_TESTS=OFF -DBUILD_EXAMPLES=OFF -DINSTALL_EXAMPLES=OFF
cmake --build "$(win "$out/vpl-build")" --parallel "${PIULINK_BUILD_JOBS:-8}"
cmake --install "$(win "$out/vpl-build")"

mkdir -p "$vpl/include/AMF" "$out/ffbuild" "$out/runtime"
cp -R "$src/amf/amf/public/include/." "$vpl/include/AMF/"
export PKG_CONFIG_LIBDIR="$(win "$vpl/lib/pkgconfig")"
unset PKG_CONFIG_PATH
cd "$out/ffbuild"
# FFmpeg recognizes src/configure and emits relative __FILE__ names. An absolute
# source path would expose the builder account and change the PE hashes.
mkdir -p src
tar --exclude=.git -cf - -C "$src/ffmpeg" . | tar -xf - -C src
# MSVC still expands __FILE__ in nested headers to absolute paths.
export _CL_="-experimental:deterministic \"-pathmap:$(cygpath -aw "$out/ffbuild")=piulink-ffmpeg\""
src/configure --toolchain=msvc --arch=x86_64 --target-os=win32 \
    --prefix=/piulink-vendor --extra-version=piulink-vendor \
    --disable-all --disable-autodetect --disable-doc --disable-debug --disable-x86asm \
    --disable-gpl --disable-version3 --disable-nonfree --disable-network \
    --disable-static --enable-shared --enable-ffmpeg --enable-avcodec --enable-avutil \
    --enable-avformat --enable-avfilter --enable-avdevice --enable-swscale --enable-swresample \
    --enable-d3d11va --enable-dxva2 --enable-amf --enable-libvpl \
    --enable-encoder=h264_amf,hevc_amf,av1_amf,h264_qsv,hevc_qsv,av1_qsv,rawvideo,wrapped_avframe \
    --enable-decoder=rawvideo,wrapped_avframe \
    --enable-parser=h264,hevc,av1 --enable-muxer=data,h264,hevc,obu,rawvideo,null \
    --enable-demuxer=rawvideo --enable-protocol=pipe,file --enable-indev=lavfi \
    --enable-filter=color,format,hwupload,hwdownload,hwmap,scale,pad,setsar,null \
    --pkg-config=/ucrt64/bin/pkgconf.exe --extra-cflags="-I../vpl/include" --extra-ldflags=-Brepro
make -j"${PIULINK_BUILD_JOBS:-8}"
make install DESTDIR="$out/ffinstall"
cp "$out/ffinstall/piulink-vendor/bin/ffmpeg.exe" "$out/runtime/ffmpeg-vendor.exe"
cp "$out/ffinstall/piulink-vendor/bin/"*.dll "$vpl/bin/libvpl.dll" "$out/runtime/"
cp "$src/ffmpeg/COPYING.LGPLv2.1" "$out/runtime/FFmpeg-LGPL-2.1.txt"
cp "$src/libvpl/LICENSE" "$out/runtime/Intel-libvpl-MIT.txt"
cp "$src/amf/LICENSE.txt" "$out/runtime/AMD-AMF-LICENSE.txt"
tar --sort=name --format=gnu --mtime="@$SOURCE_DATE_EPOCH" --owner=0 --group=0 \
    --numeric-owner --exclude=.git -cf - -C "$src" . | xz -7 -T1 > "$out/runtime/corresponding-source.tar.xz"
