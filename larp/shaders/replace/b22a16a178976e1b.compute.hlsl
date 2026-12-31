// b22a16a178976e1b, compute: CS_TransposeVecMatMulAlignedOperation, the face network's matrix times vector.
// In the frame: a group writes rows g*16 to g*16+15 of output = matrix x vector (halves), 256 columns a dispatch
// (the chunk), added to what stands there from the second chunk on. Written by hand, 24 December 2026.
// Why: the translation took 1.9 of the 2.3 ms of all 65 programs of the network; left out, the faces stood still.
// Here: four waves of 32 lanes; products are summed in 32-bit floats and rounded to a half once, where the console
// rounds after every addition. Nearer to the true sums; the same bits where every partial sum is exact in a half.
// Checked: compiled, held against the original on made-up data (lab), run in play for hours.
// Bindings: the table's three buffers as 16-bit unsigned views, its constants as raw bytes.

cbuffer UserData : register(b0, space0) { uint4 ud[2]; }; // user data 0 to 7
ByteAddressBuffer tables : register(t252, space1);

static const uint HEAP_VIEW_SLOT = 606783u;
static const uint NULL_SLOT = 999999u;
static const uint LAST = 134217727u;

uint table_entry(uint at) { return tables.Load(min(((ud[1].x + at) >> 5u) << 2u, 2147483584u)); }

RWBuffer<uint4> typed(uint at) { RWBuffer<uint4> b = ResourceDescriptorHeap[min(table_entry(at), NULL_SLOT)]; return b; }

// A 32-bit float to the nearest half (bits), ties to even.
uint f2h(float f)
{
    uint x = asuint(f);
    uint sign = (x >> 16u) & 0x8000u;
    uint a = x & 0x7FFFFFFFu;
    if (a > 0x7F800000u) return sign | 0x7E00u;   // NaN
    if (a >= 0x477FF000u) return sign | 0x7C00u;  // 65520 and up: infinity
    if (a >= 0x38800000u) {                       // a normal half
        uint r = a - 0x38000000u;
        r += 0xFFFu + ((r >> 13u) & 1u);
        return sign | (r >> 13u);
    }
    uint e = a >> 23u;
    if (e < 102u) return sign;                    // under 2^-25: zero
    uint m = (a & 0x7FFFFFu) | 0x800000u;
    uint shift = 126u - e;                        // 14 to 24
    uint q = m >> shift;
    uint rest = m & ((1u << shift) - 1u);
    uint halfway = 1u << (shift - 1u);
    if (rest > halfway || (rest == halfway && (q & 1u) != 0u)) q += 1u;
    return sign | q;
}

[WaveSize(32)]
[numthreads(128, 1, 1)]
void main(uint3 group : SV_GroupID, uint index : SV_GroupIndex)
{
    uint e = table_entry(96u);
    bool placed = (e >> 31u) != 0u;
    ByteAddressBuffer constants = ResourceDescriptorHeap[min(placed ? HEAP_VIEW_SLOT : e, NULL_SLOT)];
    uint base = placed ? (e << 4u) : 0u;
    uint4 c0 = constants.Load4(min(base, 2147483584u));       // the output's, the vector's and the matrix's offset, in 8 halves
    uint4 c1 = constants.Load4(min(base + 16u, 2147483584u)); // the vector is there; columns; rows; the chunk
    uint columns = c1.y, rows = c1.z, chunk = c1.w;

    uint wave = WaveReadLaneFirst(index >> 5u);
    uint column = (chunk << 8u) + 8u * (index & 31u);
    if ((chunk << 8u) >= columns) return;                     // as the console: nothing on, nothing written

    // This lane's eight halves of the vector, 0 past its end or where there is none.
    float4 xa = 0.0f, xb = 0.0f;
    if (c1.x != 0u && column < columns) {
        RWBuffer<uint4> vector_ = typed(32u);
        uint at = ((c0.y << 3u) + column) >> 2u;
        uint4 inside = uint4(0u, 1u, 2u, 3u) + column;
        xa = f16tof32(select(inside < columns, vector_[min(at, LAST)], 0u));
        xb = f16tof32(select(inside + 4u < columns, vector_[min(at + 1u, LAST)], 0u));
    }

    RWBuffer<uint4> matrix_ = typed(0u);
    uint first = (group.x + ud[1].y) * 16u + wave;
    float4 sums = 0.0f;
    if (column < columns) {
        uint start = (c0.z << 3u) + column;
        [unroll] for (uint k = 0u; k < 4u; k++) {
            uint row = first + 4u * k;
            uint at = (start + columns * row) >> 2u;
            sums[k] = dot(xa, f16tof32(matrix_[min(at, LAST)])) + dot(xb, f16tof32(matrix_[min(at + 1u, LAST)]));
        }
    }
    sums = WaveActiveSum(sums);

    if (WaveIsFirstLane()) {
        RWBuffer<uint4> output = typed(64u);
        [unroll] for (uint k = 0u; k < 4u; k++) {
            uint row = first + 4u * k;
            if (row < rows) {
                uint at = min((c0.x << 3u) + row, LAST);
                float old = chunk != 0u ? f16tof32(output[at].x) : 0.0f;
                uint sum = f2h(sums[k] + old);
                output[at] = uint4(sum, sum, sum, sum);
            }
        }
    }
}
