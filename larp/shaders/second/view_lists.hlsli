// The lists the title's view tables are read through, in both forms (geneva, 28 Dec 2026).
//
// A second version (arc_twins) has the root signature of the first one, so it must read the lists the FIRST one reads:
// - PAIRS: t246, two dwords an entry (the view's slot, the byte of it where the console's view begins): beside a program
//   of the translation of today.
// - without: t252 and t253, a dword an entry and the bytes a raw view begins early apart from it: in larp\shaders\replace,
//   and beside a program that is played from there.
static const uint MAX_BYTE = 2147483584u, MAX_PLACE = 134217727u;
struct View { uint slot, begin; };

#ifdef PAIRS
ByteAddressBuffer view_pairs : register(t246, space1);
View view_at(uint table, uint b)
{
    uint2 e = view_pairs.Load2(min(((table + b) >> 5u) << 3u, MAX_BYTE));
    View v = { e.x, e.y };
    return v;
}
View constants_at(uint table, uint b) { return view_at(table, b); }
#else
ByteAddressBuffer table_lists : register(t252, space1);
ByteAddressBuffer view_shifts : register(t253, space1);
uint entry(uint table, uint b) { return table_lists.Load(min(((table + b) >> 5u) << 2u, MAX_BYTE)); }
// A written or read raw view.
View view_at(uint table, uint b)
{
    uint e = entry(table, b);
    View v = { min(e, 999999u), view_shifts.Load(min(min(e, 2097151u) << 2u, MAX_BYTE)) };
    return v;
}
// Constants: with the top bit set they lie in the view of the title's own graphics heap.
View constants_at(uint table, uint b)
{
    uint e = entry(table, b);
    bool placed = (e >> 31u) != 0u;
    View v = { placed ? 606783u : min(e, 999999u), placed ? e << 4u : 0u };
    return v;
}
#endif

// A typed view has its own beginning: only the slot counts.
uint slot_at(uint table, uint b)
{
#ifdef PAIRS
    return view_at(table, b).slot;
#else
    return min(entry(table, b), 999999u);
#endif
}
uint place(uint off, uint begin) { uint at = off + begin; return min(at < begin ? off : at, MAX_BYTE); }
