// 9d1d228b02e56a96, compute: CS_GenerateRayBinOffsets of the reflections, one group of its own, by hand (geneva,
// 28 Dec 2026): ray_groups.hlsli says what it does and why. Runs for the opaque picture, water and glass.
#define PAIRS   // (its first version is a translation of today: view_lists.hlsli)
#include "ray_groups.hlsli"
cbuffer UserData : register(b0, space0) { uint4 ud[3]; };
// ud[1]: table 0, table 1, which picture (0 opaque, 1 and 2 water and glass); ud[2].z: the first group.

[numthreads(LANES, 1, 1)]
void main(uint3 group : SV_GroupID, uint lane : SV_GroupIndex)
{
    View v = constants_at(ud[1].x, 4128u);
    ByteAddressBuffer c = ResourceDescriptorHeap[v.slot];
    uint tiles = c.Load(min(v.begin + (((ud[1].z + 49u) << 4u) | 8u), MAX_BYTE));
    uint side = c.Load(min(v.begin + 180u, MAX_BYTE));      // of a big tile, in rays
    uint first = (group.x + ud[2].z) * TILES;
    uint here = tiles > first ? min(tiles - first, TILES) : 0u;
    ray_groups(ud[1].y, 0u, 32u, 64u, 96u, lane, first, here, side * side);
}
