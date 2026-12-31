// One link of the chains of aside_test.rs: what stands at one place, turned over so often that it takes the card a while,
// is added to what stands at another. dxc -T cs_6_0 -E main aside.hlsl -Fo aside.compute.dxil
RWByteAddressBuffer places : register(u0);
cbuffer link : register(b0) { uint from, to, turns, salt; };
[numthreads(64, 1, 1)] void main(uint3 id : SV_DispatchThreadID) {
    uint x = places.Load(from + 4 * id.x) ^ salt;
    for (uint i = 0; i < turns; i++) x = (x * 1664525 + 1013904223) ^ (x >> 13);
    places.Store(to + 4 * id.x, places.Load(to + 4 * id.x) + x);
}
