// 811d22a5c9d794db, compute: CS_InverseFFT_Y, the ocean's waves along the columns. Second version, group "sea".
// In the frame: the second pass of the inverse FFT, on the pictures that ddff4833d895caf0 wrote.
// As there: 16 threads of 16 points and two rounds (sixteen.hlsli) in place of 256 threads that meet eight times.
// Only the real parts are kept, every second point's sign turned (the middle of the spectrum lies at 128).
// Checked: compiled, held against the original on made-up data (lab), run in play for hours.
// Speed (lab): 62.2 to 15.1 us.
#include "sixteen.hlsli"

cbuffer UserData : register(b0, space0) { uint4 ud[2]; }
ByteAddressBuffer lists : register(t246, space1);
groupshared float2 waves[256];

[numthreads(16, 1, 1)]
void main(uint3 group : SV_GroupID, uint n : SV_GroupIndex)
{
    const uint at = ud[1].x >> 2;
    const uint4 one = lists.Load4(at), two = lists.Load4(at + 16);
    Texture2D<float4> height = ResourceDescriptorHeap[one.x];
    Texture2D<float4> sideways = ResourceDescriptorHeap[one.z];
    RWTexture2D<float4> up = ResourceDescriptorHeap[two.x];
    RWTexture2D<float4> along = ResourceDescriptorHeap[two.z];
    const uint x = group.x;
    const float sign = ((x + n) & 1) == 0 ? 1.0f : -1.0f;

    float2 z[16];
    [unroll] for (uint m = 0; m < 16; m++)
    {
        const float4 v = sideways.Load(int3(x, 16 * m + n, 0));
        z[m] = v.xz;
        waves[16 * m + n] = v.yw;
    }
    transform(z, n);
    float first[16];
    [unroll] for (uint f = 0; f < 16; f++) first[f] = z[f].x * sign;
    [unroll] for (uint i = 0; i < 16; i++) z[i] = waves[16 * i + n];
    transform(z, n);
    [unroll] for (uint o = 0; o < 16; o++) along[uint2(x, n + 16 * order(o))] = float4(first[o], z[o].x * sign, first[o].xx);

    [unroll] for (uint j = 0; j < 16; j++) z[j] = height.Load(int3(x, 16 * j + n, 0)).xy;
    transform(z, n);
    [unroll] for (uint h = 0; h < 16; h++) up[uint2(x, n + 16 * order(h))] = (z[h].x * sign).xxxx;
}
