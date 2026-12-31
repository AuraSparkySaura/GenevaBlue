// 8dd8d739047fe557, compute: CS_GenerateShaderBinOffsets. How many rays each of the 8,193 shader bins got is known; this
// makes, for the bins that got any: where the bin's rays begin in the sorted list, the list of bins of each pipeline, and
// the pipeline's dispatch arguments (groups for its fullest bin, number of its bins). A second set of bins, where the
// title has one (the reflections), goes through the same steps.
//
// geneva (28 Dec 2026), by hand from the console's program. That program asks for the pipeline of EVERY bin first (0x460:
// one word out of each record of 116 bytes, 950 KB, 8,191 far apart reads of memory a call), and then finds nearly every
// bin empty (0x484). With ray tracing off only the last two bins (a hit found in the picture; no hit) ever get rays, and
// those two do not need the records. Seven calls a frame, 0.19 ms with the timers on (14 to 71 us where the records are not
// in the card's memory any more, 8 where the call before had just read them).
// Here a bin is asked for its record when it has rays, and a wave whose bins are all empty stops after the counts.
// The same words as the console's, but for one: the beginning of an EMPTY bin is not written (there it is whatever the
// running sum held; the programs after it ask for the beginnings of the listed bins only, and an empty bin is not listed).
// The order of the bins in the lists is not fixed on the console either (atomic adds of every group).
#define PAIRS   // (its first version is a translation of today: view_lists.hlsli)
#include "view_lists.hlsli"
cbuffer UserData : register(b0, space0) { uint4 ud[3]; };
// ud[1]: table 0, table 1, number of pipelines, rays a group; ud[2]: a second set of bins, number of bins, first group.

uint rays_of(uint b, uint bin)
{
    Buffer<float4> counts = ResourceDescriptorHeap[slot_at(ud[1].y, b)];
    return asuint(counts.Load(min(bin, MAX_PLACE)).x);
}

// One set: `n` rays in `bin`. sum_at: the place of the set's running sum; the others: the set's views in table 1.
void put(uint bin, uint n, uint pipeline, uint sum_at, uint begins_at, uint args_at, uint list_at)
{
    uint all = WaveActiveSum(n);
    if (all == 0u)
        return;
    uint before = WavePrefixSum(n), first = 0u;
    if (WaveIsFirstLane())
    {
        View s = view_at(ud[1].y, 64u);
        RWByteAddressBuffer sum = ResourceDescriptorHeap[s.slot];
        sum.InterlockedAdd(place(sum_at, s.begin), all, first);
    }
    first = WaveReadLaneFirst(first);
    if (n == 0u)
        return;
    RWBuffer<float4> begins = ResourceDescriptorHeap[slot_at(ud[1].y, begins_at)];
    begins[min(bin, MAX_PLACE)] = asfloat(first + before).xxxx;
    View a = view_at(ud[1].y, args_at);
    RWByteAddressBuffer args = ResourceDescriptorHeap[a.slot];
    uint k;
    args.InterlockedMax(place(pipeline << 5u, a.begin), (n + ud[1].w - 1u) / ud[1].w);
    args.InterlockedAdd(place((pipeline << 5u) + 4u, a.begin), 1u, k);
    RWBuffer<float4> list = ResourceDescriptorHeap[slot_at(ud[1].y, list_at)];
    list[min(k + pipeline * ud[2].y, MAX_PLACE)] = asfloat(bin).xxxx;
}

[numthreads(64, 1, 1)]
void main(uint3 group : SV_GroupID, uint lane : SV_GroupIndex)
{
    uint bin = ((group.x + ud[2].z) << 6u) + lane, bins = ud[2].y;
    bool second = ud[2].x != 0u;
    uint n = 0u, m = 0u;
    if (bin < bins)
    {
        n = rays_of(32u, bin);
        if (second)
            m = rays_of(0u, bin);
    }
    if (!WaveActiveAnyTrue((n | m) != 0u))
        return;
    uint pipeline = 0u;
    if ((n | m) != 0u)
    {
        if (bin == bins - 1u)
            pipeline = ud[1].z - 1u;
        else if (bin == bins - 2u)
            pipeline = ud[1].z - 2u;
        else
        {
            View r = view_at(ud[1].x, 1152u);
            ByteAddressBuffer records = ResourceDescriptorHeap[r.slot];
            pipeline = records.Load(place(min(bin, 18512226u) * 116u, r.begin)) >> 22u;
        }
    }
    put(bin, n, pipeline, 0u, 224u, 128u, 256u);
    if (second)
        put(bin, m, pipeline, 4u, 160u, 192u, 96u);
}
