// The entries of `by_hash::FENCED_LDS`: data only, read by the code there (which says what an entry means); not part of the
// translator's identity (`crate::sources`): each program's cache key takes what applies to it.
&[
    // CS_ClassifyTilesOptimised_v2: the classifier of 16 x 16 pixel tiles that feeds the underwater mask. 32 threads, one tile each. The
    // first lane loads the header's heights and, in each pass of its two loops, a volume's record, and writes them to LDS; the other
    // lanes read them there. No `s_barrier` in it.
    0xd3c3_3084_7c59_7f3c,
    // Its BoundsCheck variant: the same but for the far edges of the tiles at the picture's border.
    0xecbd_c68c_0c21_db6f,
]
