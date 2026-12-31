#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

#include "video/out/dither.h"

int main(void)
{
    unsigned char ordered[64];
    float fruit[4096], reference[4096];
    mp_make_fruit_dither_matrix(reference, 6);
    for (int i = 0; i < 8; i++) {
        uint64_t cpu = clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID);
        uint64_t wall = clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW);
        mp_make_fruit_dither_matrix(fruit, 6);
        uint64_t fruit_wall = clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW) - wall;
        uint64_t fruit_cpu = clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID) - cpu;
        if (memcmp(reference, fruit, sizeof fruit)) {
            fputs("fruit matrix differs across calls\n", stderr);
            return 1;
        }
        wall = clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW);
        mp_make_ordered_dither_matrix(ordered, 8);
        uint64_t ordered_wall = clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW) - wall;
        printf("fruit_ms=%.4f fruit_cpu_ms=%.4f ordered_ms=%.4f sample=%u\n",
               fruit_wall / 1e6, fruit_cpu / 1e6, ordered_wall / 1e6, ordered[i]);
    }
}
