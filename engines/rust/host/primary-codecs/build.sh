#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# MSYS2 bash with x64 MSVC, nasm, make and pkgconf on PATH.
set -euo pipefail
src=$(cd "$1" && pwd -P)
lib=$(cd "$2" && pwd -P)
headers=$(cd "$3" && pwd -P)
mkdir -p "$4"
out=$(cd "$4" && pwd -P)
test ! -e "$out/build" || { echo 'Choose a fresh output directory.' >&2; exit 1; }
mkdir -p "$out"/{build/src,sdk/include,sdk/lib/pkgconfig,runtime}
export SOURCE_DATE_EPOCH=1781663615
tar --exclude=.git -cf - -C "$src" . | tar -xf - -C "$out/build/src"
cp "$lib"/include/{x264*.h,x265*.h} "$out/sdk/include/"
cp -R "$lib/include/svt-av1" "$headers/include/ffnvcodec" "$out/sdk/include/"
for codec in x264 x265; do
    cp "$lib/lib/lib$codec.lib" "$out/sdk/lib/$codec.lib"
    cp "$lib/lib/lib$codec.lib" "$out/sdk/lib/"
done
cp "$lib/lib/SvtAv1Enc.lib" "$out/sdk/lib/"
for name in x264 x265 SvtAv1Enc; do
    sed -e 's|^prefix=.*|prefix=../sdk|' -e 's|^libdir=.*|libdir=../sdk/lib|' \
        -e 's|^includedir=.*|includedir=../sdk/include|' -e 's/-llibx/-lx/g' -e 's/-l:libx264.lib/-lx264/g' \
        "$lib/lib/pkgconfig/$name.pc" > "$out/sdk/lib/pkgconfig/$name.pc"
done
sed 's|@@PREFIX@@|../sdk|g' "$headers/ffnvcodec.pc.in" > "$out/sdk/lib/pkgconfig/ffnvcodec.pc"
export PKG_CONFIG_LIBDIR="$(cygpath -am "$out/sdk/lib/pkgconfig")"
unset PKG_CONFIG_PATH
export LIB="$(cygpath -aw "$out/sdk/lib");${LIB:-}"
cd "$out/build"
export _CL_="-experimental:deterministic \"-pathmap:$(cygpath -aw "$out/build")=piulink-ffmpeg\""
src/configure --toolchain=msvc --arch=x86_64 --target-os=win32 --extra-version=piulink-primary \
    --disable-all --disable-autodetect --disable-doc --disable-debug --disable-network \
    --enable-x86asm --enable-static --disable-shared --enable-gpl --enable-ffmpeg \
    --enable-avformat --enable-avcodec --enable-avfilter --enable-avdevice --enable-swscale --enable-swresample \
    --enable-libx264 --enable-libx265 --enable-libsvtav1 --enable-nvenc --enable-ffnvcodec --enable-mediafoundation --enable-d3d11va \
    --enable-encoder=h264_nvenc,hevc_nvenc,av1_nvenc,h264_mf,hevc_mf,av1_mf,libx264,libx265,libsvtav1,rawvideo,wrapped_avframe \
    --enable-decoder=rawvideo,wrapped_avframe --enable-bsf=filter_units,h264_redundant_pps,hevc_metadata \
    --enable-parser=h264,hevc,av1 --enable-demuxer=rawvideo --enable-muxer=h264,hevc,obu,data,null,rawvideo \
    --enable-indev=lavfi --enable-filter=color,format,scale,pad,setsar,null --enable-protocol=pipe,file \
    --pkg-config=/ucrt64/bin/pkgconf.exe --extra-ldflags=-Brepro
make -j"${PIULINK_BUILD_JOBS:-8}" ffmpeg.exe
cp ffmpeg.exe "$out/runtime/"
cp "$lib"/bin/{libx264-164.dll,libx265.dll,SvtAv1Enc.dll,opus.dll} "$out/runtime/"
