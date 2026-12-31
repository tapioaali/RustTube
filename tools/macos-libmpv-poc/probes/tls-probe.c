#include <dlfcn.h>
#include <stdio.h>

int main(void) {
    void *lib = dlopen("./RustTube.app/Contents/Frameworks/libavformat.63.dylib", RTLD_NOW | RTLD_LOCAL);
    if (!lib) { fprintf(stderr, "%s\n", dlerror()); return 1; }
    void *util = dlopen("./RustTube.app/Contents/Frameworks/libavutil.61.dylib", RTLD_NOW | RTLD_LOCAL);
    if (!util) { fprintf(stderr, "%s\n", dlerror()); return 1; }
    int (*open2)(void **, const char *, int, const void *, void **) = dlsym(lib, "avio_open2");
    int (*read)(void *, unsigned char *, int) = dlsym(lib, "avio_read");
    int (*close)(void **) = dlsym(lib, "avio_closep");
    int (*set)(void **, const char *, const char *, int) = dlsym(util, "av_dict_set");
    void (*free_dict)(void **) = dlsym(util, "av_dict_free");
    if (!open2 || !read || !close || !set || !free_dict) return 2;
    void *input = NULL, *opts = NULL;
    set(&opts, "tls_verify", "1", 0);
    set(&opts, "rw_timeout", "10000000", 0);
    int rc = open2(&input, "https://raw.githubusercontent.com/mpv-player/mpv/v0.42.0/LICENSE.LGPL", 1, NULL, &opts);
    printf("HTTPS verify=1 open=%d\n", rc);
    free_dict(&opts);
    if (rc < 0) return 3;
    unsigned char data[64];
    rc = read(input, data, sizeof(data));
    printf("HTTPS body bytes=%d\n", rc);
    close(&input);
    return rc == sizeof(data) ? 0 : 4;
}
