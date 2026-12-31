// The small programs that fill a list so that its allocator grows (ahead.rs). Each reads all 60 root numbers, so that the driver
// writes them for each draw and each stage, and does nothing with them. The compiled ones beside this file were made with:
//   dxc -T cs_6_5 -E compute -Fo ahead.compute.dxil ahead.hlsl
//   dxc -T ms_6_5 -E mesh    -Fo ahead.mesh.dxil    ahead.hlsl
//   dxc -T vs_6_5 -E vertex  -Fo ahead.vertex.dxil  ahead.hlsl
//   dxc -T ps_6_5 -E pixel   -Fo ahead.pixel.dxil   ahead.hlsl
cbuffer Numbers : register(b0) { uint4 numbers[15]; }
RWByteAddressBuffer sink : register(u0);
uint all() { uint4 a = 0; for (uint i = 0; i < 15; i++) a |= numbers[i]; return a.x | a.y | a.z | a.w; }
struct Corner { float4 at : SV_Position; };

[numthreads(1, 1, 1)] void compute() { if (all() == 0xffffffff) sink.Store(0, 1); }

[outputtopology("triangle")] [numthreads(1, 1, 1)]
void mesh(out vertices Corner corners[3], out indices uint3 triangles[1]) {
    SetMeshOutputCounts(3, 1);
    float z = all() == 0xffffffff ? 1.0 : 0.5;
    corners[0].at = float4(-1, -1, z, 1); corners[1].at = float4(-1, 1, z, 1); corners[2].at = float4(1, -1, z, 1);
    triangles[0] = uint3(0, 1, 2);
}

Corner vertex(uint i : SV_VertexID) {
    Corner c; c.at = float4(i == 2 ? 1 : -1, i == 1 ? 1 : -1, all() == 0xffffffff ? 1.0 : 0.5, 1); return c;
}

float4 pixel() : SV_Target { return all() == 0xffffffff ? 1.0 : 0.0; }
