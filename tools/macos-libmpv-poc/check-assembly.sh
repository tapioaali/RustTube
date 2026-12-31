#!/bin/bash
set -euo pipefail

if [ "$#" -ne 1 ]; then
  echo "usage: $0 ASSEMBLY_WORK_DIRECTORY" >&2
  exit 2
fi

cd "$1"
for feature in HAVE_X86ASM HAVE_AVX2_EXTERNAL HAVE_FMA3_EXTERNAL CONFIG_RUNTIME_CPUDETECT; do
  grep -x "#define $feature 1" ffmpeg-9.1/config.h
done
grep -E '^X86ASM=|^X86ASMFLAGS=' ffmpeg-9.1/ffbuild/config.mak
printf 'NASM translation units: '
grep -c '^X86ASM' build-ffmpeg.log
printf '%s\n' 'AVX2 and FMA3 definitions in the linked dylibs before install stripping:'
nm -m ffmpeg-9.1/libavcodec/libavcodec.63.dylib ffmpeg-9.1/libswscale/libswscale.10.dylib \
  | awk '/\(__TEXT,__text\).*_avx2$/ && avx2++ < 5 {print}
         /\(__TEXT,__text\).*_fma3$/ && fma3++ < 5 {print}
         END {exit !(avx2 && fma3)}'
