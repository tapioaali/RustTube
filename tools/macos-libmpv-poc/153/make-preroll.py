"""Generate a paused-first-render scheduling experiment from the traced probe."""
import pathlib
import sys

source = pathlib.Path(sys.argv[1]).read_text()


def insert(before, code):
    global source
    assert source.count(before) == 1, before
    source = source.replace(before, code + before)


insert("    if (!strcmp(argv[7]", '''    const char *dither = getenv("RT_DITHER");
    if (dither)
        check(mpv_set_option_string(mpv, "dither", dither), "dither");
    int preroll = getenv("RT_PREROLL") != NULL;
    if (preroll)
        check(mpv_set_option_string(mpv, "pause", "yes"), "preroll pause");
''')
insert("            n++;", r'''            if (preroll) {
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
''')
sys.stdout.write(source)
