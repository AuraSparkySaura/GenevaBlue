// The entries of `by_hash::MEETS`: data only, read by the code there (which says what an entry means).
&[
    // CS_DrawBatch (64 x 1 x 1: one console wave; dwords 0 and 1). Thread 0 zeroes both (0x4c); each lane that
    // draws its particle takes a number from dword 1 (0x2e0, `ds_add_rtn_u32`, inside the branches of the
    // particles left); thread 0 reads the count there, reserves as many places in the list and leaves the
    // first in dword 0 (0x3e3c-0x3e54); every lane that has a number adds it to that (0x3e88). Met: behind the
    // zeroes, where all lanes are back from the particles (0x3e1c restores EXEC), and behind thread 0's
    // reservation. The one first-lane read (0x2978) is of a number made of scalars. In waves of 16 the
    // numbers go to the particles of a group in another order.
    (0xf8f5_0ab8_5e7b_10bb, 2, &[0x58, 0x3e24, 0x3e5c]),
    // CS_UpdateParticles (64 x 1 x 1: one console wave; dword 0). Thread 0 zeroes it (0x44), each lane whose
    // particle goes on living adds one (0xdb48, inside the particles' branches), and thread 0 adds what is
    // there to a counter in a buffer (0xdbf8). Met: behind the zero and where all lanes are back (0xdbd8
    // restores EXEC). The six wave results at the end (0xdc28-0xde78: least and greatest corner, largest size)
    // go from the wave's first lane into a buffer by atomic minimum and maximum: four waves put theirs in
    // one after another, with the same end. The first-lane read at 0x8f4c is of a number made of scalars.
    (0x6608_1415_3af4_3185, 1, &[0x50, 0xdbe0]),
    // CS_Emit_Dynamic_Model_AttachMesh_Skinned and its three sisters (64 x 1 x 1: one console wave), each the same but for
    // how a corner is read. Their arrays, in bytes: 0 to 28 the head (0 most, 4 issued, 8 density, 12 to issue, 16 a
    // least number, 20 entries, 24 place in the output); 28 to 1436 eleven arrays of the emitter's volumes, sixteen at
    // most; then for each entry its triangle (1436 + 4i), its particles left (1692 + 4i) and 36 bytes of corners
    // (1948 + 36i). A lane looks at one triangle and books one entry at most (atomic add on byte 20): i is under 64, and
    // the last byte is 4252.
    // Thread 0 writes the head, every lane its volume; every lane then walks the volumes for its triangle, and a hit
    // writes the entry its atomic add gave it, which no other lane touches there. Met: behind the volumes (every lane
    // is back, EXEC restored) and behind the triangles, before the number of entries is read. Thread 0 alone then
    // reserves places in the output and writes bytes 12, 16 and 24. Met behind that. From there on nothing is written
    // but by atomics on bytes 4 and 1692 + 4i, whose arrays nobody reads otherwise. Each particle goes to one lane as
    // before; in waves of 16 to another one, in another order (the console's own order hangs on it no more than ours).
    (0x5e3d_d99e_0f06_7aee, 1063, &[0x454, 0x1630, 0x177c]),
    (0xae0d_eeaf_e219_c15c, 1063, &[0x488, 0x1710, 0x186c]),
    (0x407e_ca66_9212_d400, 1063, &[0x444, 0x1630, 0x177c]),
    (0x57f1_b81d_e55c_2842, 1063, &[0x484, 0x16d8, 0x1834]),
]
