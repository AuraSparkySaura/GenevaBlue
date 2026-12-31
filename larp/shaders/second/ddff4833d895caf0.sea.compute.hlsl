// ddff4833d895caf0, compute: CS_InverseFFT_X, the ocean's waves along the rows. Second version, group "sea".
// In the frame: the first pass of the inverse FFT: height first, then the two sideways movements, i k / |k| times it.
// The console's program gives each of 256 points a thread and meets eight times, with a sine and a cosine for every
// point of every round. Here a row fits one hardware thread: 16 threads of 16 points, two rounds (sixteen.hlsli).
// Same inputs and outputs, rounding aside.
// Checked: compiled, held against the original on made-up data (lab), run in play for hours.
// Speed (lab): 59.4 to 26.2 us.
#include "sixteen.hlsli"

cbuffer UserData : register(b0, space0) { uint4 ud[2]; }
ByteAddressBuffer lists : register(t246, space1);
groupshared float2 waves[256];

[numthreads(16, 1, 1)]
void main(uint3 group : SV_GroupID, uint n : SV_GroupIndex)
{
    const uint at = ud[1].x >> 2;
    const uint4 one = lists.Load4(at), two = lists.Load4(at + 16);
    Texture2D<float4> spectrum = ResourceDescriptorHeap[one.x];
    RWTexture2D<float4> sideways = ResourceDescriptorHeap[one.z];
    RWTexture2D<float4> height = ResourceDescriptorHeap[two.x];
    ByteAddressBuffer settings = ResourceDescriptorHeap[two.z];
    const uint2 head = settings.Load2(two.w);
    const uint pick = head.y == 1 ? 1 : head.y == 2 ? 2 : 0;
    const float unit = asfloat(settings.Load(two.w + 16 + 4 * pick));
    const float tall = asfloat(settings.Load(two.w + 32 + 4 * pick));
    const float wide = asfloat(settings.Load(two.w + 48 + 4 * pick));
    precise const float now = 0.001f * asfloat(head.x);
    const uint y = group.y;
    precise const float ky = unit * (float(y) - 128.0f);

    float2 z[16];
    [unroll] for (uint m = 0; m < 16; m++)
    {
        const uint x = 16 * m + n;
        const float2 a = spectrum.Load(int3(x, y, 0)).xy, b = spectrum.Load(int3(256 - x, 256 - y, 0)).xy;
        precise const float kx = unit * (float(x) - 128.0f);
        precise const float k = max(1e-6f, sqrt(mad(kx, kx, ky * ky)));
        precise const float phase = now * sqrt(9.81f * k);
        precise const float turn = mad(phase, 0.15915494f, -trunc(phase * 0.15915494f));
        float s, c;
        sincos(turn * 6.28318530718f, s, c);
        z[m] = tall * float2(mad(a.x + b.x, c, -(a.y + b.y) * s), mad(a.x - b.x, s, (a.y - b.y) * c));
        waves[x] = z[m] * (wide / k);
    }
    transform(z, n);
    [unroll] for (uint h = 0; h < 16; h++) height[uint2(n + 16 * order(h), y)] = float4(z[h], z[h].xx);

    [unroll] for (uint i = 0; i < 16; i++)
    {
        const float2 v = waves[16 * i + n];
        z[i] = (unit * (float(16 * i + n) - 128.0f)) * float2(-v.y, v.x);
    }
    transform(z, n);
    float2 first[16] = z;
    [unroll] for (uint j = 0; j < 16; j++)
    {
        const float2 v = waves[16 * j + n];
        z[j] = ky * float2(-v.y, v.x);
    }
    transform(z, n);
    [unroll] for (uint o = 0; o < 16; o++) sideways[uint2(n + 16 * order(o), y)] = float4(first[o].x, z[o].x, first[o].y, z[o].y);
}
