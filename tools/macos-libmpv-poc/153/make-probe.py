import pathlib
import sys

source = pathlib.Path(sys.argv[1]).read_text()


def replace(old, new):
    global source
    assert source.count(old) == 1, old
    source = source.replace(old, new)


replace("static void *gl_symbol", """static void *(*trace_gl)(const char *);
static void (*trace_begin)(void);
static void (*trace_end)(int, double, uint64_t, uint64_t, uint64_t);

static void *gl_symbol""")
replace("    return dlsym(RTLD_DEFAULT, name);", """    void *wrapped = trace_gl ? trace_gl(name) : NULL;
    return wrapped ? wrapped : dlsym(RTLD_DEFAULT, name);""")
replace("    int gl = strcmp", """    trace_gl = dlsym(RTLD_DEFAULT, "trace_gl");
    trace_begin = dlsym(RTLD_DEFAULT, "trace_begin");
    trace_end = dlsym(RTLD_DEFAULT, "trace_end");
    int gl = strcmp""")
replace("    if (!strcmp(argv[7]", """    if (getenv("RT_DUMB"))
        check(mpv_set_option_string(mpv, "gpu-dumb-mode", "yes"), "gpu-dumb-mode");
    if (getenv("RT_LEGACY_SCALE")) {
        const char *names[] = {"scale", "dscale", "cscale", "correct-downscaling",
                               "linear-downscaling", "sigmoid-upscaling"};
        for (size_t i = 0; i < sizeof(names) / sizeof(*names); i++)
            check(mpv_set_option_string(mpv, names[i], i < 3 ? "bilinear" : "no"), names[i]);
    }
    if (!strcmp(argv[7]""")
replace('    check(mpv_render_context_create(&render, mpv, init), "render init");',
        r'''    double context_begin = now();
    check(mpv_render_context_create(&render, mpv, init), "render init");
    printf("CONTEXT %.3f ms\n", (now() - context_begin) * 1000);''')
replace('            check(mpv_render_context_render(render, gl ? gpu : sw), "frame");',
        '''            if (trace_begin) trace_begin();
            uint64_t cpu = trace_end ? clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID) : 0;
            uint64_t wall = trace_end ? clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW) : 0;
            check(mpv_render_context_render(render, gl ? gpu : sw), "frame");
            uint64_t submit = trace_end ? clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW) : 0;''')
replace("            n++;", """            if (trace_end) {
                uint64_t elapsed = clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW) - submit;
                cpu = clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID) - cpu;
                trace_end(n, began - start, submit - wall, elapsed, cpu);
            }
            n++;""")
sys.stdout.write(source)
