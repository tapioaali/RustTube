#define GL_SILENCE_DEPRECATION
#include <OpenGL/OpenGL.h>
#include <OpenGL/gl3.h>
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <time.h>
#include <unistd.h>
#include "client.h"
#include "render.h"
#include "render_gl.h"
#ifdef POC_TEST_DISPATCH
#include "dispatch.h"
#endif

static void *(*trace_gl)(const char *);
static void (*trace_begin)(void);
static void (*trace_end)(int, double, uint64_t, uint64_t, uint64_t);

static void *gl_symbol(void *unused, const char *name) {
    void *wrapped = trace_gl ? trace_gl(name) : NULL;
    return wrapped ? wrapped : dlsym(RTLD_DEFAULT, name);
}

static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}

static int compare(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}

static void check(int status, const char *what) {
    if (status < 0) {
        fprintf(stderr, "%s: %s\n", what, mpv_error_string(status));
        exit(1);
    }
}

int main(int argc, char **argv) {
    if (argc != 8) {
        fprintf(stderr, "usage: probe FILE gl|sw HWDEC WIDTH HEIGHT SECONDS yes|no(audio)\n");
        return 2;
    }
    setvbuf(stdout, NULL, _IOLBF, 0);
#ifdef POC_TEST_DISPATCH
    set_cpu_dispatch();
#endif
    trace_gl = dlsym(RTLD_DEFAULT, "trace_gl");
    trace_begin = dlsym(RTLD_DEFAULT, "trace_begin");
    trace_end = dlsym(RTLD_DEFAULT, "trace_end");
    int gl = strcmp(argv[2], "gl") == 0;
    int size[] = {atoi(argv[4]), atoi(argv[5])};
    double duration = atof(argv[6]);
    mpv_handle *mpv = mpv_create();
    mpv_render_context *render = NULL;
    const char *options[][2] = {
        {"config", "no"}, {"vo", "libmpv"},
        {"hwdec", argv[3]}, {"keep-open", "yes"}
    };
    for (size_t i = 0; i < sizeof(options) / sizeof(*options); i++)
        check(mpv_set_option_string(mpv, options[i][0], options[i][1]), options[i][0]);
    if (getenv("RT_DUMB"))
        check(mpv_set_option_string(mpv, "gpu-dumb-mode", "yes"), "gpu-dumb-mode");
    if (getenv("RT_LEGACY_SCALE")) {
        const char *names[] = {"scale", "dscale", "cscale", "correct-downscaling",
                               "linear-downscaling", "sigmoid-upscaling"};
        for (size_t i = 0; i < sizeof(names) / sizeof(*names); i++)
            check(mpv_set_option_string(mpv, names[i], i < 3 ? "bilinear" : "no"), names[i]);
    }
    const char *dither = getenv("RT_DITHER");
    if (dither)
        check(mpv_set_option_string(mpv, "dither", dither), "dither");
    int preroll = getenv("RT_PREROLL") != NULL;
    if (preroll)
        check(mpv_set_option_string(mpv, "pause", "yes"), "preroll pause");
    if (!strcmp(argv[7], "no"))
        check(mpv_set_option_string(mpv, "audio", "no"), "audio");
    if (getenv("RT136_WINDOW"))
        check(mpv_set_option_string(mpv, "loop-file", "inf"), "loop-file");
    check(mpv_request_log_messages(mpv, "v"), "log");
    check(mpv_initialize(mpv), "init");

    CGLContextObj context = NULL;
    GLuint fbo = 0, tex = 0;
    mpv_opengl_init_params gl_init = {.get_proc_address = gl_symbol};
    mpv_render_param init[] = {
        {MPV_RENDER_PARAM_API_TYPE, gl ? "opengl" : "sw"},
        {gl ? MPV_RENDER_PARAM_OPENGL_INIT_PARAMS : 0, &gl_init}, {0}
    };
    if (gl) {
        CGLPixelFormatObj format = NULL;
        GLint count;
        CGLPixelFormatAttribute attributes[] = {
            kCGLPFAOpenGLProfile, (CGLPixelFormatAttribute)kCGLOGLPVersion_3_2_Core,
            kCGLPFAAccelerated, kCGLPFADoubleBuffer, 0
        };
        if (CGLChoosePixelFormat(attributes, &format, &count) || !format ||
            CGLCreateContext(format, NULL, &context) || CGLSetCurrentContext(context)) {
            fprintf(stderr, "could not create accelerated CGL context\n");
            return 3;
        }
        CGLReleasePixelFormat(format);
        printf("GL renderer=%s version=%s\n", glGetString(GL_RENDERER), glGetString(GL_VERSION));
        glGenTextures(1, &tex);
#ifdef __OBJC__
        IOSurfaceRef surface = IOSurfaceCreate((__bridge CFDictionaryRef)@{
            (__bridge NSString *)kIOSurfaceWidth: @(size[0]),
            (__bridge NSString *)kIOSurfaceHeight: @(size[1]),
            (__bridge NSString *)kIOSurfaceBytesPerElement: @4,
            (__bridge NSString *)kIOSurfacePixelFormat: @((uint32_t)'BGRA')
        });
        if (!surface) return 7;
        glBindTexture(GL_TEXTURE_RECTANGLE, tex);
        CGLError rc = CGLTexImageIOSurface2D(context, GL_TEXTURE_RECTANGLE, GL_RGBA8,
                                             size[0], size[1], GL_BGRA,
                                             GL_UNSIGNED_INT_8_8_8_8_REV, surface, 0);
        if (rc) {
            fprintf(stderr, "IOSurface bind: %s\n", CGLErrorString(rc));
            return 8;
        }
#else
        glBindTexture(GL_TEXTURE_2D, tex);
        glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, size[0], size[1], 0,
                     GL_RGBA, GL_UNSIGNED_BYTE, NULL);
#endif
        glGenFramebuffers(1, &fbo);
        glBindFramebuffer(GL_FRAMEBUFFER, fbo);
#ifdef __OBJC__
        glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_RECTANGLE, tex, 0);
#else
        glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, tex, 0);
#endif
        if (glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE)
            return 4;
#ifdef __OBJC__
        interop_surface = surface;
        if (getenv("RT136_WINDOW")) open_window(context, size[0], size[1]);
#endif
    }
    double context_begin = now();
    check(mpv_render_context_create(&render, mpv, init), "render init");
    printf("CONTEXT %.3f ms\n", (now() - context_begin) * 1000);
    const char *load[] = {"loadfile", argv[1], "replace", NULL};
    check(mpv_command_async(mpv, 0, load), "loadfile");
    size_t stride = ((size_t)size[0] * 4 + 63) & ~(size_t)63;
    void *buffer = NULL;
    if (!gl && posix_memalign(&buffer, 64, stride * size[1])) return 5;
    int block = 0;
    mpv_opengl_fbo target = {fbo, size[0], size[1], GL_RGBA8};
    mpv_render_param gpu[] = {
        {MPV_RENDER_PARAM_OPENGL_FBO, &target},
        {MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, &block}, {0}
    };
    mpv_render_param sw[] = {
        {MPV_RENDER_PARAM_SW_SIZE, size}, {MPV_RENDER_PARAM_SW_FORMAT, "bgr0"},
        {MPV_RENDER_PARAM_SW_STRIDE, &stride}, {MPV_RENDER_PARAM_SW_POINTER, buffer},
        {MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, &block}, {0}
    };
    double times[4096], costs[4096];
    int n = 0, ended = 0, sample = 0, final_sample = 0;
#ifdef __OBJC__
    int transition = 0;
#endif
    double start = now();
    while (now() - start < duration) {
#ifdef __OBJC__
        if (window) {
            pump_window();
            if (closed) break;
            if (getenv("RT136_TRANSITIONS")) {
                double seconds = now() - start;
                if (transition == 0 && seconds > 4) {
                    [window setContentSize:NSMakeSize(800, 450)];
                    transition++;
                } else if (transition == 1 && seconds > 8) {
                    [window toggleFullScreen:nil];
                    transition++;
                } else if (transition == 2 && seconds > 13) {
                    [window toggleFullScreen:nil];
                    transition++;
                }
            }
            [onscreen makeCurrentContext];
        }
#endif
        mpv_event *event;
        while ((event = mpv_wait_event(mpv, 0))->event_id != MPV_EVENT_NONE) {
            if (event->event_id == MPV_EVENT_LOG_MESSAGE) {
                mpv_event_log_message *log = event->data;
                printf("[%s/%s] %s", log->prefix, log->level, log->text);
            } else if (event->event_id == MPV_EVENT_END_FILE) {
                ended = 1;
            }
        }
        if (mpv_render_context_update(render) & MPV_RENDER_UPDATE_FRAME) {
            double began = now();
            if (trace_begin) trace_begin();
            uint64_t cpu = trace_end ? clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID) : 0;
            uint64_t wall = trace_end ? clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW) : 0;
            check(mpv_render_context_render(render, gl ? gpu : sw), "frame");
            uint64_t submit = trace_end ? clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW) : 0;
            if (gl) glFlush();
#ifdef __OBJC__
            if (window) show_frame(fbo, size[0], size[1]);
#endif
            if (n < 4096) {
                times[n] = began - start;
                costs[n] = (now() - began) * 1000;
            }
            if (trace_end) {
                uint64_t elapsed = clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW) - submit;
                cpu = clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID) - cpu;
                trace_end(n, began - start, submit - wall, elapsed, cpu);
            }
            if (preroll) {
                int configured = 0;
                double position;
                if (mpv_get_property(mpv, "vo-configured", MPV_FORMAT_FLAG, &configured) >= 0 &&
                    configured &&
                    mpv_get_property(mpv, "time-pos", MPV_FORMAT_DOUBLE, &position) >= 0) {
                    int unpause = 0;
                    check(mpv_set_property(mpv, "pause", MPV_FORMAT_FLAG, &unpause), "preroll unpause");
                    printf("PREROLL frame=%d position=%.6f wall=%.6f\n", n, position, now() - start);
                    preroll = 0;
                }
            }
            n++;
        }
        const char *props[] = {
            "hwdec-current", "video-params/pixelformat", "current-vo", "vo-configured",
            "time-pos", "frame-drop-count", "decoder-frame-drop-count", "audio-pts", "avsync"
        };
        double elapsed = now() - start;
        if (elapsed >= 1 + sample * 2 || (!final_sample && elapsed >= duration - 0.02)) {
            printf("SAMPLE %.3f renders=%d", elapsed, n);
            for (size_t i = 0; i < sizeof(props) / sizeof(*props); i++) {
                char *value = mpv_get_property_string(mpv, props[i]);
                if (value) printf(" %s=%s", props[i], value);
                mpv_free(value);
            }
            puts("");
            sample++;
            final_sample = elapsed >= duration - 0.02;
        }
        if (ended) break;
        usleep(1000);
    }
    struct rusage usage;
    getrusage(RUSAGE_SELF, &usage);
    double elapsed = now() - start;
    double cpu = usage.ru_utime.tv_sec + usage.ru_stime.tv_sec +
        (usage.ru_utime.tv_usec + usage.ru_stime.tv_usec) / 1e6;
    int measured = 0;
    double gaps[4096], calls[4096];
    for (int i = 0; i < n && i < 4096; i++) {
        printf("FRAME %d %.6f %.3f\n", i, times[i], costs[i]);
        if (i && times[i-1] >= 2 && times[i] < 14) {
            gaps[measured] = (times[i] - times[i-1]) * 1000;
            calls[measured++] = costs[i];
        }
    }
    qsort(gaps, measured, sizeof(double), compare);
    qsort(calls, measured, sizeof(double), compare);
    printf("RESULT frames=%d wall=%.3fs CPU=%.1f%% RSS=%.1fMiB mid_n=%d",
           n, elapsed, 100 * cpu / elapsed, usage.ru_maxrss / 1048576.0, measured);
    if (measured) printf(" gap_p50=%.2fms gap_p95=%.2fms call_p50=%.2fms call_p95=%.2fms",
                         gaps[measured/2], gaps[measured*95/100],
                         calls[measured/2], calls[measured*95/100]);
    puts("");
    if (gl) {
        unsigned char pixels[4 * 16];
        glBindFramebuffer(GL_FRAMEBUFFER, fbo);
        glReadPixels(size[0]/2, size[1]/2, 4, 4, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
        printf("POST_BENCH_READBACK gl_error=%x first=%u,%u,%u,%u\n",
               glGetError(), pixels[0], pixels[1], pixels[2], pixels[3]);
#ifdef __OBJC__
        glFinish();
        int verified = verify_metal(interop_surface, size[0], size[1], pixels);
        CFRelease(interop_surface);
        if (!verified) return 9;
#endif
    }
    mpv_render_context_free(render);
    mpv_terminate_destroy(mpv);
    if (context) CGLReleaseContext(context);
    free(buffer);
    return n == 0;
}
