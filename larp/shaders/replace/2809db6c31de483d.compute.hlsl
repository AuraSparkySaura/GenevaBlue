// 2809db6c31de483d, compute: CS_GenerateRayBinOffsets of the screen's light probes, one group of its own, by hand
// (geneva, 28 Dec 2026): ray_groups.hlsli says what it does and why. A big tile is 256 probes of 128 rays.
#include "../second/ray_groups.hlsli"
cbuffer UserData : register(b0, space0) { uint4 ud[2]; };   // ud[1].y: table 1, ud[1].z: the first group

[numthreads(LANES, 1, 1)]
void main(uint3 group : SV_GroupID, uint lane : SV_GroupIndex)
{
    View v = constants_at(ud[1].y, 128u);
    ByteAddressBuffer c = ResourceDescriptorHeap[v.slot];
    uint2 size = c.Load2(min(v.begin + 144u, MAX_BYTE));
    uint layers = c.Load(min(v.begin + 500u, MAX_BYTE));
    uint tiles = size.x * size.y, first = (group.x + ud[1].z) * TILES;
    uint here = tiles > first ? min(tiles - first, TILES) : 0u;
    ray_groups(ud[1].y, 0u, 64u, 96u, 32u, lane, first, here, layers << 15u);
}
