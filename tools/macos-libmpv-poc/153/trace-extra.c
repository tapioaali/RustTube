#define trace_end trace_end_base
#define trace_gl trace_gl_base
#include "trace.c"
#undef trace_gl
#undef trace_end

enum extra_stage {
    GET_DICT, SET, REMOVE, COLOR_SPACE, RETAIN, RELEASE,
    SUB_IMAGE, BUFFER_DATA, SHADER_SOURCE, FRAMEBUFFER_STATUS, EXTRA_STAGES
};
static struct {
    _Atomic uint64_t count, ns;
} extra[EXTRA_STAGES];

static void extra_record(enum extra_stage stage, uint64_t begin)
{
    atomic_fetch_add_explicit(&extra[stage].ns, ticks(CLOCK_MONOTONIC_RAW) - begin,
                              memory_order_relaxed);
    atomic_fetch_add_explicit(&extra[stage].count, 1, memory_order_relaxed);
}

static CFDictionaryRef trace_get_dict(CVBufferRef buffer, CVAttachmentMode mode)
{
    uint64_t begin = ticks(CLOCK_MONOTONIC_RAW);
    CFDictionaryRef result = CVBufferGetAttachments(buffer, mode);
    extra_record(GET_DICT, begin);
    return result;
}
INTERPOSE(trace_get_dict, CVBufferGetAttachments);

static void trace_set(CVBufferRef buffer, CFStringRef key, CFTypeRef value, CVAttachmentMode mode)
{
    uint64_t begin = ticks(CLOCK_MONOTONIC_RAW);
    CVBufferSetAttachment(buffer, key, value, mode);
    extra_record(SET, begin);
}
INTERPOSE(trace_set, CVBufferSetAttachment);

static void trace_remove(CVBufferRef buffer, CFStringRef key)
{
    uint64_t begin = ticks(CLOCK_MONOTONIC_RAW);
    CVBufferRemoveAttachment(buffer, key);
    extra_record(REMOVE, begin);
}
INTERPOSE(trace_remove, CVBufferRemoveAttachment);

static CGColorSpaceRef trace_color_space(CFDictionaryRef dict)
{
    uint64_t begin = ticks(CLOCK_MONOTONIC_RAW);
    CGColorSpaceRef result = CVImageBufferCreateColorSpaceFromAttachments(dict);
    extra_record(COLOR_SPACE, begin);
    return result;
}
INTERPOSE(trace_color_space, CVImageBufferCreateColorSpaceFromAttachments);

static CVPixelBufferRef trace_retain(CVPixelBufferRef buffer)
{
    uint64_t begin = ticks(CLOCK_MONOTONIC_RAW);
    CVPixelBufferRef result = CVPixelBufferRetain(buffer);
    extra_record(RETAIN, begin);
    return result;
}
INTERPOSE(trace_retain, CVPixelBufferRetain);

static void trace_release(CVPixelBufferRef buffer)
{
    uint64_t begin = ticks(CLOCK_MONOTONIC_RAW);
    CVPixelBufferRelease(buffer);
    extra_record(RELEASE, begin);
}
INTERPOSE(trace_release, CVPixelBufferRelease);

#define GL_EXTRA(stage, name, args, call) \
    static void t_##name args { \
        uint64_t begin = active ? ticks(CLOCK_MONOTONIC_RAW) : 0; \
        name call; \
        if (active) extra_record(stage, begin); \
    }
GL_EXTRA(SUB_IMAGE, glTexSubImage1D, (GLenum t, GLint l, GLint x, GLsizei w,
                                     GLenum f, GLenum y, const void *p), (t,l,x,w,f,y,p))
GL_EXTRA(SUB_IMAGE, glTexSubImage2D, (GLenum t, GLint l, GLint x, GLint y, GLsizei w,
                                     GLsizei h, GLenum f, GLenum s, const void *p), (t,l,x,y,w,h,f,s,p))
GL_EXTRA(SUB_IMAGE, glTexSubImage3D, (GLenum t, GLint l, GLint x, GLint y, GLint z, GLsizei w,
                                     GLsizei h, GLsizei d, GLenum f, GLenum s, const void *p),
                                     (t,l,x,y,z,w,h,d,f,s,p))
GL_EXTRA(BUFFER_DATA, glBufferData, (GLenum t, GLsizeiptr s, const void *p, GLenum u), (t,s,p,u))
GL_EXTRA(SHADER_SOURCE, glShaderSource, (GLuint s, GLsizei c, const GLchar *const *p, const GLint *n),
                                        (s,c,p,n))

static GLenum t_glCheckFramebufferStatus(GLenum target)
{
    uint64_t begin = active ? ticks(CLOCK_MONOTONIC_RAW) : 0;
    GLenum result = glCheckFramebufferStatus(target);
    if (active) extra_record(FRAMEBUFFER_STATUS, begin);
    return result;
}

void *trace_gl(const char *name)
{
    PICK(glTexSubImage1D);
    PICK(glTexSubImage2D);
    PICK(glTexSubImage3D);
    PICK(glBufferData);
    PICK(glShaderSource);
    PICK(glCheckFramebufferStatus);
    return trace_gl_base(name);
}

void trace_end(int frame, double offset, uint64_t render, uint64_t flush, uint64_t cpu)
{
    static int steady_begin, steady_end;
    static const char *label[] = {
        "dict", "set", "remove", "color_space", "retain", "release",
        "sub_image", "buffer_data", "shader_source", "framebuffer_status"
    };
    trace_end_base(frame, offset, render, flush, cpu);
    if (frame == 0 || (!steady_begin && offset >= 2) || (!steady_end && offset >= 14)) {
        steady_begin |= offset >= 2;
        steady_end |= offset >= 14;
        printf("EXTRA %d %.6f", frame, offset);
        for (int i = 0; i < EXTRA_STAGES; i++)
            printf(" %s=%llu/%llu", label[i],
                   atomic_load_explicit(&extra[i].count, memory_order_relaxed),
                   atomic_load_explicit(&extra[i].ns, memory_order_relaxed));
        puts("");
    }
}
