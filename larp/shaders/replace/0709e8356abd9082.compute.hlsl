// 0709e8356abd9082 (CS_SmallMatMulAlignedOperation): C += A x B, halves, a 32 x 32 tile a group, k in a chunk of 256.
// The same arithmetic as f8425d3c03df62a0.compute.hlsl, with a tile of 32 instead of 64 and 8 x 8 threads.
#define T 32
// Bindings, as in b22a16a178976e1b.compute.hlsl: user data b0 space0
// 8 dwords (dword 4 = the table's byte offset in t252 times 8, dword 5 = first group in x of this part of a dispatch),
// the table lists in t252 space1, the table's views as typed buffers through the descriptor heap, the table's constant
// view as raw bytes.
cbuffer UserData : register(b0, space0) { uint4 ud[2]; };
ByteAddressBuffer tables : register(t252, space1);

static const uint HEAP_VIEW_SLOT = 606783u;
static const uint NULL_SLOT = 999999u;
static const uint LAST = 134217727u;

uint table_entry(uint at) { return tables.Load(min(((ud[1].x + at) >> 5u) << 2u, 2147483584u)); }

RWBuffer<uint4> typed4(uint at) { RWBuffer<uint4> b = ResourceDescriptorHeap[min(table_entry(at), NULL_SLOT)]; return b; }
RWBuffer<uint> typed1(uint at) { RWBuffer<uint> b = ResourceDescriptorHeap[min(table_entry(at), NULL_SLOT)]; return b; }

// The table's constant view (table byte 96): rows 0 and 1 (16 bytes each).
void constants(out uint4 c0, out uint4 c1)
{
    uint e = table_entry(96u);
    bool placed = (e >> 31u) != 0u;
    ByteAddressBuffer cb = ResourceDescriptorHeap[min(placed ? HEAP_VIEW_SLOT : e, NULL_SLOT)];
    uint base = placed ? (e << 4u) : 0u;
    c0 = cb.Load4(min(base, 2147483584u));
    c1 = cb.Load4(min(base + 16u, 2147483584u));
}

// Halves are moved as their 16 bits and summed in 32 bits, rounded to a half ONCE, when the tile is added to C. The console
// rounds every product and every sum to a half, so this is NOT bit for bit the console: whole numbers come out exactly, and on
// made-up numbers the sums lay nearer to the true ones than the console's own (its error is about six times as large). A form that
// rounds as the console does needs five times the instructions and took 3 to 5 times as long on an Arc 140T.
float4 four(uint2 w) { return f16tof32(uint4(w.x, w.x >> 16u, w.y, w.y >> 16u)); }
uint hbits(float v) { return (uint)asuint16((float16_t)v); }   // (to the nearest half; f32tof16 cuts toward nought on this card)

// Tile T x T of C per group, (T/4)^2 threads of 4 x 4 outputs, k in stages of T, double-buffered group shared memory.
groupshared uint2 As[2][T][T / 4];      // A[row][quad of 4 k]
groupshared uint2 Bs[2][T][T / 4];      // B[k][quad of 4 columns]

#define NTX (T / 4)

uint2 pack4(uint4 t) { return uint2((t.x & 0xFFFFu) | (t.y << 16u), (t.z & 0xFFFFu) | (t.w << 16u)); }

[WaveSize(16)]
[numthreads((T / 4) * (T / 4), 1, 1)]
void main(uint3 group : SV_GroupID, uint index : SV_GroupIndex)
{
    uint4 c0, c1;
    constants(c0, c1);
    uint M = c1.x, K = c1.y, N = c1.z, chunk = c1.w;
    uint kstart = chunk << 8u;
    uint kend = min(kstart + 256u, K);
    uint nstage = kend > kstart ? (kend - kstart + (T - 1u)) / T : 0u;

    uint tx = index % NTX, ty = index / NTX;
    uint rowbase = (group.x + ud[1].y) * T + 4u * ty;   // this thread's four rows of A and C
    uint colbase = group.y * T + 4u * tx;               // its four columns of B and C
    RWBuffer<uint4> A = typed4(64u);
    RWBuffer<uint4> B = typed4(0u);
    RWBuffer<uint4> C = typed4(32u);
    uint aoff = c0.y << 3u, boff = c0.z << 3u;

    float4 acc[4];
    [unroll] for (uint j = 0u; j < 4u; j++) acc[j] = 0.0;
    bool mine = rowbase < M && colbase < N;   // (what lies past the matrix is not summed: nothing of it is stored)

    uint2 la[4], lb[4];
    if (nstage != 0u) {
        // stage 0 straight into buffer 0
        [unroll] for (uint j = 0u; j < 4u; j++) {
            uint r = rowbase + j, k0 = kstart + 4u * tx;
            la[j] = (r < M && k0 < K) ? pack4(A[min((k0 + r * K + aoff) >> 2u, LAST)]) : uint2(0u, 0u);
            uint k = kstart + 4u * ty + j;
            lb[j] = (k < K && colbase < N) ? pack4(B[min((k * N + colbase + boff) >> 2u, LAST)]) : uint2(0u, 0u);
        }
        [unroll] for (uint j2 = 0u; j2 < 4u; j2++) { As[0][4u * ty + j2][tx] = la[j2]; Bs[0][4u * ty + j2][tx] = lb[j2]; }
    }
    GroupMemoryBarrierWithGroupSync();

    for (uint s = 0u; s < nstage; s++) {
        uint kb = kstart + s * T;
        uint buf = s & 1u;
        bool more = s + 1u < nstage;
        if (more) {   // the next stage's reads are in flight while this one is computed
            uint kn = kb + T;
            [unroll] for (uint j = 0u; j < 4u; j++) {
                uint r = rowbase + j, k0 = kn + 4u * tx;
                la[j] = (r < M && k0 < K) ? pack4(A[min((k0 + r * K + aoff) >> 2u, LAST)]) : uint2(0u, 0u);
                uint k = kn + 4u * ty + j;
                lb[j] = (k < K && colbase < N) ? pack4(B[min((k * N + colbase + boff) >> 2u, LAST)]) : uint2(0u, 0u);
            }
        }
        if (mine) for (uint g = 0u; g < T / 4u; g++) {
            if (kb + 4u * g >= K) break;   // all four k past K: A and B are 0 there, the term is +0 and acc + 0 = acc
            float4 a[4], b[4];   // a[j]: row j, the four k; b[i]: k = 4g + i, the four columns
            [unroll] for (uint j = 0u; j < 4u; j++) a[j] = four(As[buf][4u * ty + j][g]);
            [unroll] for (uint i = 0u; i < 4u; i++) b[i] = four(Bs[buf][4u * g + i][tx]);
            [unroll] for (uint j3 = 0u; j3 < 4u; j3++) acc[j3] += a[j3].x * b[0] + a[j3].y * b[1] + a[j3].z * b[2] + a[j3].w * b[3];
        }
        if (more) {
            [unroll] for (uint j = 0u; j < 4u; j++) { As[buf ^ 1u][4u * ty + j][tx] = la[j]; Bs[buf ^ 1u][4u * ty + j][tx] = lb[j]; }
        }
        GroupMemoryBarrierWithGroupSync();
    }

    // C = C + acc, as the console does it even when no stage ran (acc = 0): rows under M, a quad whose first column is under N.
    if (colbase < N) {
        [unroll] for (uint j = 0u; j < 4u; j++) {
            uint r = rowbase + j;
            if (r < M) {
                uint at = min(((c0.x << 3u) + r * N + colbase) >> 2u, LAST);
                float4 s = f16tof32(C[at]) + acc[j];
                C[at] = uint4(hbits(s.x), hbits(s.y), hbits(s.z), hbits(s.w));
            }
        }
    }
}
