#!/bin/bash
set -euo pipefail
cd "${MPV153_DIR:-$HOME/mpv-153}"
prior="${MPV152_DIR:-$HOME/mpv-152}"
builder="$prior/recipe/tools/macos-libmpv-poc/build-mpv.sh"
work="$PWD/prewarm-build"
mkdir "$work"
cp -Rp "$prior/asm/"{mpv-0.42.0,prefix,tools} "$work/"
source="$work/mpv-0.42.0/video/out/gpu/video.c"
cp "$source" video-prewarm-original.c
python3 make-dither-prewarm.py "$source"
diff -u --label a/video/out/gpu/video.c --label b/video/out/gpu/video.c \
    video-prewarm-original.c "$source" >dither-prewarm.patch || test "$?" -eq 1
MPV_POC_WORK="$work" JOBS=3 bash "$builder" >prewarm-build.log 2>&1 || {
    tail -60 prewarm-build.log >&2
    exit 1
}
lib="$PWD/libmpv.2.dylib"
cp -L "$work/prefix/lib/libmpv.2.dylib" "$lib"
install_name_tool -id @loader_path/libmpv.2.dylib "$lib"
while read -r edge; do
    case "$edge" in
        /usr/lib/*|/System/Library/*) ;;
        *)
            name="$(basename "$edge")"
            case "$name" in
                libavcodec.*) name=libavcodec.63.dylib ;;
                libavfilter.*) name=libavfilter.12.dylib ;;
                libavformat.*) name=libavformat.63.dylib ;;
                libavutil.*) name=libavutil.61.dylib ;;
                libfreetype.*) name=libfreetype.6.dylib ;;
                libfribidi.*) name=libfribidi.0.dylib ;;
                libharfbuzz.*) name=libharfbuzz.0.dylib ;;
                libplacebo.*) name=libplacebo.387.dylib ;;
                libswresample.*) name=libswresample.7.dylib ;;
                libswscale.*) name=libswscale.10.dylib ;;
            esac
            test -f "$prior/asm/package/RustTube.app/Contents/Frameworks/$name"
            install_name_tool -change "$edge" "@loader_path/$name" "$lib"
            ;;
    esac
done < <(otool -L "$lib" | awk 'NR > 2 { print $1 }')
codesign --force --sign - "$lib"
otool -L "$lib"
otool -l "$lib" | grep -A5 LC_BUILD_VERSION
if otool -l "$lib" | grep -q LC_RPATH; then
    echo "unexpected LC_RPATH" >&2
    exit 1
fi
shasum -a 256 "$lib"
