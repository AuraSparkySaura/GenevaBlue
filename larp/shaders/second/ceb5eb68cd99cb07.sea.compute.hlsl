// ceb5eb68cd99cb07, compute: CS_MinTimestepReduce, the least of each square of 32x32 cells. Group "sea".
// In the frame: one value a square. The console's program gives each of 256 threads a square of 2x2 cells and
// halves the group in eight rounds through group memory, with a wait in each. Here a hardware thread finds the
// least of its own lanes without memory: each writes its own, one wait, the first thread takes the least.
// Same inputs, same output. Checked: compiled, held against the original on made-up data (lab), run in play
// for hours. Speed (lab): 0.09 to 0.03 ms.
cbuffer UserData : register(b0, space0) { uint4 ud[2]; }
ByteAddressBuffer lists : register(t246, space1);

static const uint THREADS = 256;
groupshared float parts[THREADS / 4];

[numthreads(16, 16, 1)]
void main(uint3 group : SV_GroupID, uint3 thread : SV_GroupThreadID, uint n : SV_GroupIndex)
{
    const uint at = ud[1].x >> 2;
    const uint4 one = lists.Load4(at);
    // Nothing to simulate: the list of what lies in the water is empty, the picture stays as it is.
    ByteAddressBuffer lying = ResourceDescriptorHeap[one.x];
    uint bytes;
    lying.GetDimensions(bytes);
    if ((max(bytes, one.y) - one.y) / 16 == 0) return;

    Texture2D<float4> steps = ResourceDescriptorHeap[one.z];
    uint2 size;
    steps.GetDimensions(size.x, size.y);
    const uint2 cell = (group.xy * 16 + thread.xy) * 2;
    float least = 1000000.0f;
    if (all(cell < size))
    {
        const float2 upper = float2(steps.Load(uint3(cell, 0)).x, steps.Load(uint3(cell.x | 1, cell.y, 0)).x);
        const float2 lower = float2(steps.Load(uint3(cell.x, cell.y | 1, 0)).x, steps.Load(uint3(cell | 1, 0)).x);
        least = min(min(upper.x, upper.y), min(lower.x, lower.y));
    }
    least = WaveActiveMin(least);
    const uint lanes = WaveGetLaneCount();
    if (WaveIsFirstLane()) parts[n / lanes] = least;
    GroupMemoryBarrierWithGroupSync();
    if (n != 0) return;
    for (uint i = 0; i < THREADS / lanes; i++) least = min(least, parts[i]);
    RWTexture2D<float4> to = ResourceDescriptorHeap[lists.Load(at + 16)];
    to[group.xy] = least;
}
