// e4576c6eca0f8ce3 (CS_SmallMatMulOperation): C += A x B, halves, the unaligned form (every view element is one half), a 32 x 32 tile a group.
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

// Tile 32 x 32 of C per group, 8 x 8 threads of 4 x 4 outputs, k in stages of 32, every view element is one half (R16).
// The tile's halves are fetched in pairs by consecutive threads (consecutive halves of a row), and kept in group shared
// memory as pairs of halves in one dword.
#define T 32
groupshared uint As[2][T][T / 2];      // A[row][pair of k]
groupshared uint Bs[2][T][T / 2];      // B[k][pair of columns]

// Fetch one stage (k = kb .. kb + T - 1) of the tile's halves as pairs, the console's guards: A element under M rows and
// k under K; B element only if its k is under K and the first column of its quad of four is under N (the quad's other
// columns are read as they are, past N they are the next row's halves, never stored).
void fetch(RWBuffer<uint> A, RWBuffer<uint> B, uint kb, uint index, uint gr, uint gc, uint M, uint K, uint N, uint aoff, uint boff, out uint pa[8], out uint pb[8])
{
    [unroll] for (uint m = 0u; m < 8u; m++) {
        uint p = index + 64u * m;
        uint rr = p >> 4u, q = p & 15u;
        uint r = gr + rr, k = kb + 2u * q;
        uint ea = (r < M && k < K) ? (A[min(k + r * K + aoff, LAST)] & 0xFFFFu) : 0u;
        uint eb = (r < M && k + 1u < K) ? (A[min(k + 1u + r * K + aoff, LAST)] & 0xFFFFu) : 0u;
        pa[m] = ea | (eb << 16u);
        uint kk = kb + rr, cc = gc + 2u * q;
        bool okb = kk < K && (gc + 4u * (q >> 1u)) < N;
        uint fa = okb ? (B[min(kk * N + cc + boff, LAST)] & 0xFFFFu) : 0u;
        uint fb = okb ? (B[min(kk * N + cc + 1u + boff, LAST)] & 0xFFFFu) : 0u;
        pb[m] = fa | (fb << 16u);
    }
}

[WaveSize(16)]
[numthreads(64, 1, 1)]
void main(uint3 group : SV_GroupID, uint index : SV_GroupIndex)
{
    uint4 c0, c1;
    constants(c0, c1);
    uint M = c1.x, K = c1.y, N = c1.z, chunk = c1.w;
    uint kstart = chunk << 8u;
    uint kend = min(kstart + 256u, K);
    uint nstage = kend > kstart ? (kend - kstart + (T - 1u)) / T : 0u;

    uint tx = index & 7u, ty = index >> 3u;
    uint gr = (group.x + ud[1].y) * T;     // first row of the tile
    uint gc = group.y * T;                 // first column of the tile
    uint rowbase = gr + 4u * ty;
    uint colbase = gc + 4u * tx;
    RWBuffer<uint> A = typed1(0u);
    RWBuffer<uint> B = typed1(32u);
    RWBuffer<uint> C = typed1(64u);
    uint aoff = c0.y << 3u, boff = c0.z << 3u;

    float4 acc[4];
    [unroll] for (uint j = 0u; j < 4u; j++) acc[j] = 0.0;
    bool mine = rowbase < M && colbase < N;   // (what lies past the matrix is not summed: nothing of it is stored)

    uint pa[8], pb[8];
    // the tile's pairs: pair p = index + 64 m (m = 0..7), row (or k) p / 16, pair p % 16
    if (nstage != 0u) {
        fetch(A, B, kstart, index, gr, gc, M, K, N, aoff, boff, pa, pb);
        [unroll] for (uint m2 = 0u; m2 < 8u; m2++) {
            uint p = index + 64u * m2;
            As[0][p >> 4u][p & 15u] = pa[m2];
            Bs[0][p >> 4u][p & 15u] = pb[m2];
        }
    }
    GroupMemoryBarrierWithGroupSync();

    for (uint st = 0u; st < nstage; st++) {
        uint kb = kstart + st * T;
        uint buf = st & 1u;
        bool more = st + 1u < nstage;
        if (more) fetch(A, B, kb + T, index, gr, gc, M, K, N, aoff, boff, pa, pb);   // in flight while this stage is computed
        if (mine) for (uint g = 0u; g < T / 4u; g++) {
            if (kb + 4u * g >= K) break;   // all four k past K: the term is +0 (A and B are 0 there) and acc + 0 = acc
            float4 a[4], b[4];   // a[j]: row j, the four k; b[i]: k = 4g + i, the four columns
            [unroll] for (uint j = 0u; j < 4u; j++) a[j] = four(uint2(As[buf][4u * ty + j][2u * g], As[buf][4u * ty + j][2u * g + 1u]));
            [unroll] for (uint i = 0u; i < 4u; i++) b[i] = four(uint2(Bs[buf][4u * g + i][2u * tx], Bs[buf][4u * g + i][2u * tx + 1u]));
            [unroll] for (uint j3 = 0u; j3 < 4u; j3++) acc[j3] += a[j3].x * b[0] + a[j3].y * b[1] + a[j3].z * b[2] + a[j3].w * b[3];
        }
        if (more) {
            [unroll] for (uint m3 = 0u; m3 < 8u; m3++) {
                uint p = index + 64u * m3;
                As[buf ^ 1u][p >> 4u][p & 15u] = pa[m3];
                Bs[buf ^ 1u][p >> 4u][p & 15u] = pb[m3];
            }
        }
        GroupMemoryBarrierWithGroupSync();
    }

    // C = C + acc per element, rows under M, a column only while it is under N and every column before it was (the console
    // stops at the first one that is not), as the console does it even when no stage ran.
    [unroll] for (uint j = 0u; j < 4u; j++) {
        uint r = rowbase + j;
        if (r < M) {
            [unroll] for (uint n = 0u; n < 4u; n++) {
                uint col = colbase + n;
                if (col < N) {
                    uint at = min((c0.x << 3u) + r * N + col, LAST);
                    C[at] = hbits(f16tof32(C[at]) + acc[j][n]);
                }
            }
        }
    }
}
