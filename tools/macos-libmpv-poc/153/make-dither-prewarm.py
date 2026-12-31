"""Move the default fruit matrix generation ahead of frame loading in a scratch source."""
import pathlib
import sys

path = pathlib.Path(sys.argv[1])
source = path.read_text()


def replace(old, new):
    global source
    assert source.count(old) == 1, old
    source = source.replace(old, new)


marker = "static void pass_dither("
assert source.count(marker) == 1
source = source.replace(marker, """static void prepare_fruit_dither_matrix(struct gl_video *p, int sizeb)
{
    int size = 1 << sizeb;
    if (p->last_dither_matrix_size == size)
        return;
    p->last_dither_matrix =
        talloc_realloc(p, p->last_dither_matrix, float, size * size);
    mp_make_fruit_dither_matrix(p->last_dither_matrix, sizeb);
    p->last_dither_matrix_size = size;
}

""" + marker)
replace("""            if (p->last_dither_matrix_size != size) {
                p->last_dither_matrix = talloc_realloc(p, p->last_dither_matrix,
                                                       float, size * size);
                mp_make_fruit_dither_matrix(p->last_dither_matrix, sizeb);
                p->last_dither_matrix_size = size;
            }""", "            prepare_fruit_dither_matrix(p, sizeb);")
replace("""    init_gl(p);
    reinit_from_options(p);
    return p;""", """    init_gl(p);
    reinit_from_options(p);
    // Warm only the default 64x64 CPU matrix. GL texture creation stays lazy.
    if (p->opts.dither_algo == DITHER_FRUIT && p->opts.dither_depth >= 0 &&
        p->opts.dither_size == 6)
        prepare_fruit_dither_matrix(p, p->opts.dither_size);
    return p;""")
path.write_text(source)
