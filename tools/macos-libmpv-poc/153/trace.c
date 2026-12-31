#define GL_SILENCE_DEPRECATION
#include <OpenGL/OpenGL.h>
#include <OpenGL/gl3.h>
#include <CoreVideo/CoreVideo.h>
#include <IOSurface/IOSurface.h>
#include <VideoToolbox/VideoToolbox.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

enum stage { MAP, SURFACE, ATTACH, GEN, BIND, COMPILE, LINK, ALLOC, DRAW, FINISH, STAGES };
static const char *names[] = {
    "map", "surface", "attach", "gen", "bind", "compile", "link", "alloc", "draw", "finish"
};
struct counter { uint64_t count, ns, cpu; };
static _Thread_local struct counter counters[STAGES];
static _Thread_local int active;
static _Thread_local unsigned maps[2], errors;
static _Thread_local uintptr_t pixel_buffer;
static _Atomic uint64_t attachment_count, attachment_ns;
static _Atomic uint64_t decode_count, decode_ns, wait_count, wait_ns;

static uint64_t ticks(clockid_t clock)
{
    return clock_gettime_nsec_np(clock);
}

static void record(enum stage stage, uint64_t begin, uint64_t cpu)
{
    counters[stage].ns += ticks(CLOCK_MONOTONIC_RAW) - begin;
    if (cpu)
        counters[stage].cpu += ticks(CLOCK_THREAD_CPUTIME_ID) - cpu;
    counters[stage].count++;
}

#define INTERPOSE(replacement, original) \
    __attribute__((used, section("__DATA,__interpose"))) \
    static const void *entry_##original[] = { (const void *)replacement, (const void *)original }

static CGLError trace_map(CGLContextObj ctx, GLenum target, GLenum internal,
                          GLsizei width, GLsizei height, GLenum format, GLenum type,
                          IOSurfaceRef surface, GLuint plane)
{
    if (!active)
        return CGLTexImageIOSurface2D(ctx, target, internal, width, height, format, type, surface, plane);
    uint64_t cpu = ticks(CLOCK_THREAD_CPUTIME_ID);
    uint64_t begin = ticks(CLOCK_MONOTONIC_RAW);
    CGLError result = CGLTexImageIOSurface2D(ctx, target, internal, width, height, format, type, surface, plane);
    record(MAP, begin, cpu);
    if (plane < 2)
        maps[plane] = IOSurfaceGetID(surface);
    errors += result != kCGLNoError;
    return result;
}
INTERPOSE(trace_map, CGLTexImageIOSurface2D);

static IOSurfaceRef trace_surface(CVPixelBufferRef buffer)
{
    uint64_t begin = active ? ticks(CLOCK_MONOTONIC_RAW) : 0;
    IOSurfaceRef surface = CVPixelBufferGetIOSurface(buffer);
    if (active) {
        record(SURFACE, begin, 0);
        pixel_buffer = (uintptr_t)buffer;
    }
    return surface;
}
INTERPOSE(trace_surface, CVPixelBufferGetIOSurface);

static CFTypeRef trace_attachment(CVBufferRef buffer, CFStringRef key, CVAttachmentMode *mode)
{
    uint64_t begin = ticks(CLOCK_MONOTONIC_RAW);
    CFTypeRef result = CVBufferGetAttachment(buffer, key, mode);
    atomic_fetch_add_explicit(&attachment_ns, ticks(CLOCK_MONOTONIC_RAW) - begin, memory_order_relaxed);
    atomic_fetch_add_explicit(&attachment_count, 1, memory_order_relaxed);
    if (active)
        record(ATTACH, begin, 0);
    return result;
}
INTERPOSE(trace_attachment, CVBufferGetAttachment);

static OSStatus trace_decode(VTDecompressionSessionRef session, CMSampleBufferRef sample,
                             VTDecodeFrameFlags flags, void *refcon, VTDecodeInfoFlags *out)
{
    uint64_t begin = ticks(CLOCK_MONOTONIC_RAW);
    OSStatus status = VTDecompressionSessionDecodeFrame(session, sample, flags, refcon, out);
    atomic_fetch_add_explicit(&decode_ns, ticks(CLOCK_MONOTONIC_RAW) - begin, memory_order_relaxed);
    atomic_fetch_add_explicit(&decode_count, 1, memory_order_relaxed);
    return status;
}
INTERPOSE(trace_decode, VTDecompressionSessionDecodeFrame);

static OSStatus trace_wait(VTDecompressionSessionRef session)
{
    uint64_t begin = ticks(CLOCK_MONOTONIC_RAW);
    OSStatus status = VTDecompressionSessionWaitForAsynchronousFrames(session);
    atomic_fetch_add_explicit(&wait_ns, ticks(CLOCK_MONOTONIC_RAW) - begin, memory_order_relaxed);
    atomic_fetch_add_explicit(&wait_count, 1, memory_order_relaxed);
    return status;
}
INTERPOSE(trace_wait, VTDecompressionSessionWaitForAsynchronousFrames);

#define GL_TRACE(stage, name, args, call) \
    static void t_##name args { \
        uint64_t begin = active ? ticks(CLOCK_MONOTONIC_RAW) : 0; \
        name call; \
        if (active) record(stage, begin, 0); \
    }
GL_TRACE(GEN, glGenTextures, (GLsizei n, GLuint *ids), (n, ids))
GL_TRACE(BIND, glBindTexture, (GLenum target, GLuint id), (target, id))
GL_TRACE(COMPILE, glCompileShader, (GLuint shader), (shader))
GL_TRACE(LINK, glLinkProgram, (GLuint program), (program))
GL_TRACE(ALLOC, glTexImage2D, (GLenum t, GLint l, GLint i, GLsizei w, GLsizei h,
                            GLint b, GLenum f, GLenum y, const void *p), (t,l,i,w,h,b,f,y,p))
GL_TRACE(DRAW, glDrawArrays, (GLenum mode, GLint first, GLsizei count), (mode, first, count))
GL_TRACE(FINISH, glFinish, (void), ())
INTERPOSE(t_glFinish, glFinish);

void *trace_gl(const char *name)
{
#define PICK(symbol) if (!strcmp(name, #symbol)) return t_##symbol
    PICK(glGenTextures);
    PICK(glBindTexture);
    PICK(glCompileShader);
    PICK(glLinkProgram);
    PICK(glTexImage2D);
    PICK(glDrawArrays);
    PICK(glFinish);
    return NULL;
}

void trace_begin(void)
{
    memset(counters, 0, sizeof counters);
    maps[0] = maps[1] = errors = 0;
    pixel_buffer = 0;
    active = 1;
}

void trace_end(int frame, double offset, uint64_t render, uint64_t flush, uint64_t cpu)
{
    active = 0;
    printf("TRACE %d %.6f %llu %llu %llu %lx %u %u %u %llu %llu",
           frame, offset, render, flush, cpu, pixel_buffer, maps[0], maps[1], errors,
           atomic_load_explicit(&attachment_count, memory_order_relaxed),
           atomic_load_explicit(&attachment_ns, memory_order_relaxed));
    for (int i = 0; i < STAGES; i++)
        printf(" %s=%llu/%llu/%llu", names[i], counters[i].count, counters[i].ns, counters[i].cpu);
    printf(" decode=%llu/%llu wait=%llu/%llu",
           atomic_load_explicit(&decode_count, memory_order_relaxed),
           atomic_load_explicit(&decode_ns, memory_order_relaxed),
           atomic_load_explicit(&wait_count, memory_order_relaxed),
           atomic_load_explicit(&wait_ns, memory_order_relaxed));
    puts("");
}
