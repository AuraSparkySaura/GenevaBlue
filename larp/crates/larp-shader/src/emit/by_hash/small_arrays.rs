// The entries of `by_hash::SMALL_ARRAYS`: data only, read by the code there (which says what an
// entry means); not part of the translator's identity (`crate::sources`).
&[
    // CS_WriteRasterClassificationResults: v5..v29 hold, for each of 25 lists, how many lanes of the
    // wave below this one are in it (`v_mbcnt`, at most 63). Written at 0xf7c, once for each list in the
    // loop 0xf40-0xfb4, read at 0x10d8 in the loop 0x1080-0x110c; nothing between touches them.
    (0xb8f3_f797_9d6b_bc50, 5, 25),
]
