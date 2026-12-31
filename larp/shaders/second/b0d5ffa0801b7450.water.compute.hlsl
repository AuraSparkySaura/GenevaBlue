// b0d5ffa0801b7450, compute: CS_AssembleComputeList, the shallow water's list of patches to work on. Group "water".
// In the frame: a group is a patch of 16x16 cells; it is listed if one of the six runs of 64 cells of its 18x18
// holds a wet cell and a cell that moves or is off the rest level by more than 0.001 (console 0x110-0x208).
// The console asks each wave of 64 and counts in group memory over two rounds with waits. Here one wave of 32
// walks the cells, keeps a bit a run for either question and asks once. The list's order is not fixed either way.
// Checked: compiled, held against the original on made-up data (lab), run in play for hours.
// View lists in t246.
cbuffer UserData : register(b0, space0) { uint4 ud[2]; };
// Two dwords an entry: the slot of the view and the byte of it where the console's view begins.
ByteAddressBuffer table_lists : register(t246, space1);
static const uint MAX_BYTE = 2147483584u;

uint2 entry(uint b) { return table_lists.Load2(min(((ud[1].x + b) >> 5u) << 3u, MAX_BYTE)); }
// A place in a written view, through the raw view that begins some bytes before it.
uint place(uint off, uint shift) { uint at = off + shift; return min(at < shift ? off : at, MAX_BYTE); }

static const uint CELLS = 324u, STEP = 4u;

[WaveSize(32)]
[numthreads(32, 1, 1)]
void main(uint3 group : SV_GroupID, uint lane : SV_GroupIndex)
{
    uint2 ce = entry(128u);
    ByteAddressBuffer c = ResourceDescriptorHeap[ce.x];
    uint cb = ce.y;
    int2 size = asint(c.Load2(min(cb + 16u, MAX_BYTE)));
    float rest = asfloat(c.Load(min(cb + 52u, MAX_BYTE)));
    Texture2D<float4> state = ResourceDescriptorHeap[entry(0u).x];
    Texture2D<float4> water = ResourceDescriptorHeap[entry(32u).x];
    int2 first = int2(group.xy << 4u) - 1;

    uint seen = 0u;                 // bits 0-5: a wet cell in the run, 8-13: a raised or moving one
    [loop] for (uint k = 0u; k < CELLS; k += 32u * STEP)
    {
        float s[STEP]; float3 w[STEP]; uint run[STEP]; bool in_pool[STEP]; uint i;
        [unroll] for (i = 0u; i < STEP; i++)
        {
            uint n = k + i * 32u + lane;
            int2 at = first + int2(n % 18u, n / 18u);
            in_pool[i] = n < CELLS && all(at >= 0) && all(at < size);
            run[i] = n >> 6u;
            s[i] = state.Load(int3(at, 0)).x;
            w[i] = water.Load(int3(at, 0)).xyz;
        }
        [unroll] for (i = 0u; i < STEP; i++)
        {
            float h = w[i].x, hh = h * h;
            float per = 1.0 / (max(asfloat(0x3c23d70au), hh) + hh);
            float2 v = (h + h) * w[i].zy * per;
            bool moves = asfloat(0x3a83126fu) < abs(h - rest) || asfloat(0x3c23d70bu) < dot(v, v);
            uint bits = ((asuint(s[i]) & 1u) != 0u ? 1u : 0u) | (moves ? 256u : 0u);
            seen |= in_pool[i] ? bits << run[i] : 0u;
        }
    }
    seen = WaveActiveBitOr(seen);
    if (WaveIsFirstLane() && (seen & (seen >> 8u) & 63u) != 0u)
    {
        uint2 ne = entry(96u), le = entry(64u);
        RWByteAddressBuffer count = ResourceDescriptorHeap[ne.x];
        RWByteAddressBuffer list = ResourceDescriptorHeap[le.x];
        uint at;
        count.InterlockedAdd(place(0u, ne.y), 1u, at);
        uint shift = le.y;
        list.Store2(place(at * 16u, shift), group.xy);
        list.Store2(place(at * 16u + 8u, shift), uint2(0u, 0u));
    }
}
