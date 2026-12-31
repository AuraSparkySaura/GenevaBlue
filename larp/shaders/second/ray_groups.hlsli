// Shared by 2809db6c31de483d (light probes) and 9d1d228b02e56a96 (reflections), both CS_GenerateRayBinOffsets.
//
// In: how many rays each big tile sends into each of eight directions. Out: where a direction's rays begin in its tile's
// part of the ray list, the list of trace groups (each word the first ray of a group; in the last group of a direction
// the number of its rays in the top five bits, 0 for a full 32), and the number of groups in the first word of the
// trace's dispatch arguments.
//
// Written by hand (28 Dec 2026). In the console's programs the lane of a tile writes the groups of its tile one
// after the other, direction after direction. The probes have four tiles here: four lanes write up to 8,160 words in turn
// while the whole card waits for them (80 us for one group, 62 at the least, timers on). Here every lane writes its share
// of each direction. The same words in the same places: direction by direction, in each tile by tile.
//
#include "view_lists.hlsli"
static const uint TILES = 64u, WAYS = 8u, LANES = 128u, MOST = 4096u;

groupshared uint rays_of[WAYS * TILES];     // the rays of a direction (row) of a tile
groupshared uint before[WAYS * TILES];      // the rays of the tile's directions before it
groupshared uint start;                     // the groups counted before this program's

// table: the program's table 1; counts, args, begins, groups: its views there; first, here: this group's first tile and
// how many it has; part: the rays a tile's part of the ray list has room for.
void ray_groups(uint table, uint counts_at, uint args_at, uint begins_at, uint groups_at, uint lane, uint first, uint here, uint part)
{
    uint d, t;
    if (lane < here)
    {
        Buffer<float4> counts = ResourceDescriptorHeap[slot_at(table, counts_at)];
        uint n[WAYS], sum = 0u;
        [unroll] for (d = 0u; d < WAYS; d++)
            n[d] = asuint(counts.Load(min((first + lane) * WAYS + d, MAX_PLACE)).x);
        RWBuffer<float4> begins = ResourceDescriptorHeap[slot_at(table, begins_at)];
        [unroll] for (d = 0u; d < WAYS; d++)
        {
            rays_of[d * TILES + lane] = n[d];
            before[d * TILES + lane] = sum;
            begins[min((first + lane) * WAYS + d, MAX_PLACE)] = asfloat(sum).xxxx;
            sum += n[d];
        }
    }
    GroupMemoryBarrierWithGroupSync();
    if (lane == 0u)
    {
        uint groups = 0u, old = 0u;
        [loop] for (d = 0u; d < WAYS; d++)
            [loop] for (t = 0u; t < here; t++)
            {
                groups += (rays_of[d * TILES + t] + 31u) >> 5u;
            }
        if (groups != 0u)
        {
            View a = view_at(table, args_at);
            RWByteAddressBuffer args = ResourceDescriptorHeap[a.slot];
            args.InterlockedAdd(place(0u, a.begin), groups, old);
        }
        start = old;
    }
    GroupMemoryBarrierWithGroupSync();
    RWBuffer<float4> list = ResourceDescriptorHeap[slot_at(table, groups_at)];
    uint at = start;
    [loop] for (d = 0u; d < WAYS; d++)
        [loop] for (t = 0u; t < here; t++)
        {
            uint n = rays_of[d * TILES + t], groups = (n + 31u) >> 5u;
            uint ray = (first + t) * part + before[d * TILES + t];
            [loop] for (uint i = lane; i < min(groups, MOST); i += LANES)
                list[min(at + i, MAX_PLACE)] = asfloat(((ray + (i << 5u)) & 134217727u) | (i + 1u == groups ? n << 27u : 0u)).xxxx;
            at += groups;
        }
}
