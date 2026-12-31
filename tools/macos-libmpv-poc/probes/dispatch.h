#include "libavutil/cpu.h"

static void set_cpu_dispatch(void)
{
    const char *mode = getenv("POC_DISPATCH");
    if (!mode)
        return;
    int (*get_flags)(void) = dlsym(RTLD_DEFAULT, "av_get_cpu_flags");
    void (*force_flags)(int) = dlsym(RTLD_DEFAULT, "av_force_cpu_flags");
    if (!get_flags || !force_flags || (strcmp(mode, "native") && strcmp(mode, "masked"))) {
        fprintf(stderr, "cannot apply FFmpeg CPU dispatch mode: %s\n", mode);
        exit(2);
    }

    int detected = get_flags();
    int mask = AV_CPU_FLAG_AVX2 | AV_CPU_FLAG_FMA3;
    if (!strcmp(mode, "masked"))
        force_flags(detected & ~mask);
    printf("CPU_DISPATCH mode=%s detected=%#x active=%#x\n", mode, detected, get_flags());
}
