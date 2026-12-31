// The entries of `by_hash::ONE_WAVE_LDS`: data only, read by the code there (which says what
// an entry means); not part of the translator's identity (`crate::sources`): each
// program's cache key takes what applies to it (`crate::emit::rules_for`).
&[
    // CS_GenerateShadowMasks_Checkerboard_NoHair (a wave32 console program: `s_mov_b32 s25,
    // exec_lo`, `s_wqm_b32 exec_lo, exec_lo` at 0x2c-0x30; 32 threads, one group an 8 x 8 pixel
    // tile, one lane per pixel of the frame's checkerboard half, 0x34-0x9c). It has no
    // `s_barrier`, one `ds_write` and one `ds_read`, both of dword 0 (the addresses set at 0x7b48
    // and 0x7c30). Per shadowed local light (the loop back at 0x81d0 to 0x1458):
    // - one lane alone (the mask made at 0x12ac, `v_cmp_eq_u32 s23, v21, v24`: thread 0, the
    //   translation's lane 0) decides whether the tile's shadow is one value or needs a block
    //   of the atlas, stores the tile's word in the table (`image_store` 0x7b6c) and writes it to
    //   LDS dword 0 (`ds_write_b32` 0x7b60);
    // - EXEC goes back to the pass's lanes (`s_mov_b32 exec_lo, s20`, 0x7c28) and every one of
    //   them reads that dword (`ds_read_b32` 0x7c38); unless it is under 0x100 (0x7c44,
    //   `s_cbranch_vccnz` 0x7c4c) each stores its own texels of the block.
    // The first lane at the read is the writer whenever thread 0 is among the pass's lanes; when
    // it is not, no lane wrote in this pass and every lane reads the dword an earlier pass left,
    // as the first of them does.
    // Both accesses lie in a region the structure takes for one only some lanes run, so no
    // barrier can order them. With no order, a thread that does not write may read the dword as
    // it was before: it then takes the tile for one value and stores nothing, and of the block
    // only the writing lane's texels are right. Seen on an Intel Arc 140T (three runs
    // of 6 and 9 Dec 2026): local lights' shadows in 8 x 8 pixel tiles that are dark but for a
    // dot or a two-pixel dash at the top left, beside tiles that are right (those the lane gave
    // one value); the same with the ray-traced step and the decal resolves left out (the last run), which
    // leaves this program as the block's writer. inferred from the picture and the code; the
    // block's texels were not read back, and what the host's compiler does with the read was not
    // looked at.
    0x5cf00dc39042edaf,
    // CS_TraceShadowRays_Checkerboard (wave32, 32 threads, one group a tile). Thread 0 alone writes
    // the tile's word to LDS dword 0 (`ds_write_b32` 0x26f4); all 32 lanes read it at 0x27f0, and
    // again at 0x2b48 and 0x2bec, which nothing writes after. No `s_barrier` lies between. Unlike
    // that, a lane that reads the dword as it was before takes its tile for one value and stores
    // nothing: the same shadow tiles with one dot as above, on the lights whose shadows this
    // program makes.
    0x559d9f0184e15fe3,
]
