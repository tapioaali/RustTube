#include <dlfcn.h>
#include <stdio.h>
#include "libavutil/cpu.h"

int main(int argc, char **argv)
{
    if (argc != 2) {
        fprintf(stderr, "usage: %s PATH_TO_LIBAVUTIL\n", argv[0]);
        return 2;
    }

    void *lib = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
    if (!lib) {
        fprintf(stderr, "%s\n", dlerror());
        return 1;
    }
    int (*cpu_flags)(void) = dlsym(lib, "av_get_cpu_flags");
    const char *(*version)(void) = dlsym(lib, "av_version_info");
    const char *(*configuration)(void) = dlsym(lib, "avutil_configuration");
    if (!cpu_flags || !version || !configuration) {
        fprintf(stderr, "missing libavutil entry point\n");
        return 1;
    }
    int flags = cpu_flags();
    printf("ffmpeg=%s\nconfiguration=%s\n", version(), configuration());
    printf("cpu_flags=%#x SSE4.2=%d AVX=%d AVX2=%d FMA3=%d\n", flags,
           !!(flags & AV_CPU_FLAG_SSE42), !!(flags & AV_CPU_FLAG_AVX),
           !!(flags & AV_CPU_FLAG_AVX2), !!(flags & AV_CPU_FLAG_FMA3));
    dlclose(lib);
    return 0;
}
