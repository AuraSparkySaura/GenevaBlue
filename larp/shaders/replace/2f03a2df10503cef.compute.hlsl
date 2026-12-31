// 2f03a2df10503cef, compute: CS_DepthProcessingHBO {deferred_tiled}. Hand-written, exact by intent.
// In the frame: one thread a 2 x 2 pixel quad, a 16 x 16 tile a group. Makes the depth products (full, half and
// quarter size), per-tile depth bounds, flags, places of the nearest and farthest pixel and marks in a 3-D grid.
// Against the plain translation (23 group barriers a group, 510 groups at 480 x 272, 4.0 to 4.7 ms a frame):
// one barrier and no wave operation; each thread does its own work and stores, then the tile's values are folded.
// Checked: compiled, held against the translation on made-up data (lab, also in a CPU interpreter), run in play
// for hours. Views: textures of table 0 (+0x6c0, +0x920, +0xdc0, +0xfa0) and table 1 +0x20; outputs in table 1.
// Open: a tile whose z bound is NaN in all 64 quads may give a NaN with other payload bits than the console's.

cbuffer UserData : register(b0, space0) { uint4 ud[2]; };   // ud[1].x table 0 (dword 4), .y table 1 (dword 5)

ByteAddressBuffer table_lists : register(t252, space1);
ByteAddressBuffer view_shifts : register(t253, space1);
SamplerState gather_sampler : register(s0, space0);    // the console's sampler words 0x92, 0xc00000, 0x14000000
SamplerState sample_sampler : register(s1, space0);    // 0x92, 0xc00000, 0x18500000

#define P precise

static const uint NULL_SLOT = 999999u;
static const uint HEAP_VIEW_SLOT = 606783u;
static const uint MAX_BYTE = 2147483584u;
static const uint MAX_ELEMENT = 134217727u;

// What each thread leaves for the folds (index: the thread, x + 8 y).
groupshared uint g_least[64];       // v38 at 0xe94 as bits: the quad's least depth
groupshared uint g_zmin[64];        // v36: the quad's least z
groupshared uint g_zmax[64];        // v37: the quad's greatest z
groupshared uint g_zfar[64];        // v1 at 0xfb8: its greatest z among pixels with d != 0
groupshared uint g_kmin[64];        // v31 at 0x1084: its least key
groupshared uint g_kmax[64];        // v23 at 0x116c: its greatest key
groupshared uint g_or[64];          // v38 at 0xb98
groupshared uint g_and[64];         // v39 at 0xba0
groupshared uint g_some[64];        // 1 when one of its four d is not 0 (0xf90-0xfb4, 0x115c)
groupshared uint g_bits[64];        // v0 at 0x1bc4

// ---- the tables ----
uint list_word(uint table, uint b) { return table_lists.Load(min(((table + b) >> 5u) << 2u, MAX_BYTE)); }
uint view_slot(uint table, uint b) { return min(list_word(table, b), NULL_SLOT); }

// Row `row` (16 bytes) of a table's constant view, by its list entry.
uint4 table_cbv(uint e, uint row)
{
    bool placed = (e >> 31u) != 0u;
    ByteAddressBuffer b = ResourceDescriptorHeap[min(placed ? HEAP_VIEW_SLOT : e, NULL_SLOT)];
    return b.Load4(min((placed ? (e << 4u) : 0u) + (row << 4u), MAX_BYTE));
}

// A raw buffer of a table read by scalar loads: in the heap view at entry << 4 when the entry's top bit is
// set, else the raw view at the slot, which begins `base` bytes before the title's.
struct Raw { uint slot; uint base; };
Raw raw_of(uint e)
{
    bool placed = (e >> 31u) != 0u;
    Raw r;
    r.slot = min(placed ? HEAP_VIEW_SLOT : e, NULL_SLOT);
    r.base = placed ? (e << 4u) : view_shifts.Load(min(min(e, 2097151u) << 2u, MAX_BYTE));
    return r;
}
uint raw_u(Raw r, uint off)
{
    ByteAddressBuffer b = ResourceDescriptorHeap[r.slot];
    uint at = off + r.base;
    return b.Load(min(at < r.base ? off : at, MAX_BYTE));
}
float raw_f(Raw r, uint off) { return asfloat(raw_u(r, off)); }

// ---- the console's float operations, as the translation makes them ----
float lmul(float a, float b) { P float r = a * b; return (a == 0.0f || b == 0.0f) ? 0.0f : r; }   // v_mul_legacy_f32
float fmin_c(float a, float b)      // v_min_f32
{
    uint o = asuint(a) | asuint(b);
    P float r = min(a, b);
    return (o & 0x7fffffffu) == 0u ? asfloat(o) : r;
}
float fmax_c(float a, float b)      // v_max_f32
{
    uint o = asuint(a) | asuint(b);
    P float r = max(a, b);
    return (o & 0x7fffffffu) == 0u ? asfloat(asuint(a) & asuint(b)) : r;
}
bool nan_bits(float f) { return (asuint(f) & 0x7fffffffu) > 0x7f800000u; }
float med3_c(float a, float b, float c)     // v_med3_f32
{
    P float lo = min(a, b);
    P float hi = max(a, b);
    P float t = min(hi, c);
    P float median = max(lo, t);
    P float least = min(lo, c);
    return (nan_bits(a) || nan_bits(b) || nan_bits(c)) ? least : median;
}
float sat(float x) { P float r = saturate(x); return r; }                                // the clamp modifier
float rcp_c(float x) { P float r = 1.0f / x; return r; }                                 // v_rcp_f32
float sat_self(float x) { return sat(fmax_c(x, x)); }                                    // v_max_f32 x, x clamp
bool inf_bits(float f) { return (asuint(f) & 0x7fffffffu) == 0x7f800000u; }              // v_cmp_class_f32 0x204
float h16(uint w) { return f16tof32(w); }                                                // an f16 operand (low 16 bits)

// v_cvt_f16_f32, to nearest even, on the bits.
uint f16_bits(float f)
{
    uint x = asuint(f);
    uint sign = (x >> 16u) & 0x8000u;
    uint a = x & 0x7fffffffu;
    uint rebased = a - 0x38000000u;
    uint normal = (rebased + 0xfffu + ((rebased >> 13u) & 1u)) >> 13u;
    normal = normal >= 0x7c00u ? 0x7c00u : normal;
    normal = a == 0x7f800000u ? 0x7c00u : normal;
    uint e = a >> 23u;
    uint s = 126u - e;
    s = s > 31u ? 31u : s;
    uint mant = (a & 0x7fffffu) | 0x800000u;
    mant = e == 0u ? 0u : mant;
    uint q = mant >> s;
    uint s1 = (s - 1u) & 31u;
    uint half_bit = (mant >> s1) & 1u;
    uint rest = (mant & ((1u << s1) - 1u)) != 0u ? 1u : 0u;
    uint den = q + (half_bit & (rest | (q & 1u)));
    uint r = a < 0x38800000u ? den : normal;
    r = a > 0x7f800000u ? (((a >> 13u) & 0x3ffu) | 0x7e00u) : r;
    return r | sign;
}

// 0x128-0x1c0 (and 0x228, 0x308, 0x3ec): the class test of a pixel's word and byte.
bool pushed_class(uint b, uint m)
{
    uint b3 = b & 3u;
    if (b3 == 0u || (b & 7u) == 2u)
        return true;
    if (b3 != 1u)
        return false;
    return (m != 29u && (m - 21u) > 1u) || m == 0u;
}

// 0x79c-0x818 (and its three copies): a cell of the level's grid gets 2 when its centre lies before P.
void mark(RWBuffer<float4> grid, uint element, float dx, float dy, float dz, float nx, float ny, float nz)
{
    P float d2 = dy * dy;
    d2 = mad(dx, dx, d2);
    d2 = mad(dz, dz, d2);
    P float r = rsqrt(d2);
    P float vy = lmul(r, dy);
    P float vx = lmul(r, dx);
    P float vz = lmul(r, dz);
    P float dot_ = lmul(-ny, vy);
    dot_ = mad(-nx, vx, dot_);
    dot_ = sat(mad(vz, -nz, dot_));
    P bool before = 0.0f < dot_;                    // 0x7e0
    if (before)
    {
        float two = asfloat(2u);
        grid[min(element, MAX_ELEMENT)] = float4(two, two, two, two);
    }
}

[numthreads(64, 1, 1)]
void main(uint3 group : SV_GroupID, uint t : SV_GroupIndex)
{
    uint lx = t & 7u;                           // v0
    uint ly = (t >> 3u) & 7u;                   // v1
    uint4 u = ud[1u];
    uint table0 = u.x;                          // s4
    uint table1 = u.y;                          // s5
    uint X = (group.x << 3u) + lx;              // 0x24: v4
    uint Y = (group.y << 3u) + ly;              // 0x34: v5
    uint x1 = (X << 1u) | 1u;                   // v31
    uint y1 = (Y << 1u) | 1u;                   // v34

    // 0x2c, 0x8c: table 1 +0x180, constants s56..s59.
    float4 ca = asfloat(table_cbv(list_word(table1, 384u), 0u));
    P float uvx = lmul(ca.x, float(x1));        // 0xac: v18
    P float uvy = lmul(ca.y, float(y1));        // 0xb0: v19
    P float far1 = ca.w + 1.0f;                 // 0xb4: v29
    float2 uv = float2(uvx, uvy);

    // 0xc0-0xd8: the four gathers.
    Texture2D<float4> t_depth = ResourceDescriptorHeap[view_slot(table0, 3520u)];
    Texture2D<float4> t_word = ResourceDescriptorHeap[view_slot(table0, 1728u)];
    Texture2D<float4> t_byte = ResourceDescriptorHeap[view_slot(table0, 2336u)];
    Texture2D<float4> t_g = ResourceDescriptorHeap[view_slot(table0, 4000u)];
    float4 d4 = t_depth.GatherRed(gather_sampler, uv);
    uint4 b4 = asuint(t_word.GatherGreen(gather_sampler, uv));
    float4 a4 = t_byte.GatherAlpha(gather_sampler, uv);
    float4 g4 = t_g.GatherRed(gather_sampler, uv);

    Raw frame = raw_of(list_word(table0, 704u));        // table 0 +0x2c0
    Raw extra = raw_of(list_word(table0, 768u));        // table 0 +0x300
    Raw view = raw_of(list_word(table1, 0u));           // table 1 +0x0

    float d[4] = { d4.x, d4.y, d4.z, d4.w };            // v10..v13
    uint b[4] = { b4.x, b4.y, b4.z, b4.w };             // v6..v9
    float g[4] = { g4.x, g4.y, g4.z, g4.w };            // v36..v39
    float al[4] = { a4.x, a4.y, a4.z, a4.w };           // v47..v50
    uint m[4];                                          // v17, v16, v15, v14
    float gap[4];                                       // v42, v41, v35, v30: s59 + 1 - d
    float z[4];                                         // v21..v24
    float push[4];                                      // v43, v44, v46, v48
    bool pushed[4];                                     // v45, v47, v49, v50
    uint p;
    [unroll]
    for (p = 0u; p < 4u; p += 1u)
    {
        P float gp = far1 - d[p];                       // 0x108-0x114
        gap[p] = gp;
        m[p] = uint(lmul(255.0f, al[p])) & 31u;         // 0x11c, 0x130, 0x164
        P float zp = lmul(ca.z, rcp_c(gp));             // 0x124-0x168
        P float pu = 0.0f;
        bool has = pushed_class(b[p], m[p]) && (0.0f < d[p] || 0.0f > d[p]);   // 0x1c4-0x1dc
        if (has)
        {
            float s = raw_f(extra, 308u);               // 0x1e4
            P float w = mad(g[p], 2.0f, -1.0f);         // 0x1f0
            P float q = lmul(lmul(asfloat(0x40384a12u), abs(w)), w);   // 0x1fc, 0x208
            pu = lmul(s, q);                            // 0x210
            zp = mad(-q, s, zp);                        // 0x214
        }
        z[p] = zp;
        push[p] = pu;
        pushed[p] = has;
    }

    // 0x4c8-0x598: the ray through uv, the quad's z bounds, the point.
    P float ndy = mad(uvy, -2.0f, 1.0f);                // v28
    P float ndx = mad(uvx, 2.0f, -1.0f);                // v33
    P float zmin = fmin_c(z[0], fmin_c(fmin_c(z[1], z[2]), z[3]));     // 0x4f4, 0x508: v36
    P float zmax = fmax_c(z[0], fmax_c(fmax_c(z[1], z[2]), z[3]));     // 0x500, 0x50c: v37
    P float rx = mad(raw_f(view, 16u), ndx, mad(ndy, raw_f(view, 20u), raw_f(view, 24u)));   // v39
    P float ry = mad(raw_f(view, 28u), ndx, mad(ndy, raw_f(view, 32u), raw_f(view, 36u)));   // v38
    P float rz = mad(raw_f(view, 40u), ndx, mad(ndy, raw_f(view, 44u), raw_f(view, 48u)));   // v40
    P float len2 = ry * ry;                             // 0x554
    len2 = mad(rx, rx, len2);                           // 0x560
    len2 = mad(rz, rz, len2);                           // 0x568
    P float zsel = (((Y ^ X) & 1u) == 0u) ? zmax : zmin;   // 0x540, 0x55c, 0x56c
    P float rs = rsqrt(len2);                           // 0x570
    P float px = lmul(rx, zsel);                        // v27
    P float py = lmul(ry, zsel);                        // v28
    P float pz = lmul(rz, zsel);                        // v61
    P float nx = lmul(rx, rs);                          // v58
    P float ny = lmul(ry, rs);                          // v59
    P float nz = lmul(rz, rs);                          // v60

    // 0x59c: the quad's greatest z at (X, Y).
    RWTexture2D<float4> o_zmax = ResourceDescriptorHeap[view_slot(table1, 288u)];
    o_zmax[uint2(X, Y)] = float4(zmax, zmax, zmax, zmax);

    // 0x5a8-0x67c: the first level whose cube holds the point, or the last.
    uint level = 0u;                                    // s21, v62
    P float cx = mad(raw_f(frame, 1212u), px, raw_f(frame, 1200u));    // v38
    P float cy = mad(raw_f(frame, 1212u), py, raw_f(frame, 1204u));    // v39
    P float cz = mad(raw_f(frame, 1292u), pz, raw_f(frame, 1208u));    // v40
    bool outside = false;                               // v63
    for (uint pass = 0u; pass < 4096u; pass += 1u)
    {
        outside = abs(cx) > 1.0f || abs(cy) > 1.0f || abs(cz) > 1.0f;  // 0x610-0x634
        bool more = false;
        if (outside)
            more = (raw_u(frame, 1836u) - 1u) > level;  // 0x648-0x660
        if (!more)
            break;
        level += 1u;                                    // 0x5cc
        uint o = level << 4u;
        P float sc = raw_f(frame, o + 1212u);
        cx = mad(sc, px, raw_f(frame, o + 1200u));      // 0x5f8
        cy = mad(sc, py, raw_f(frame, o + 1204u));      // 0x600
        cz = mad(raw_f(frame, o + 1292u), pz, raw_f(frame, o + 1208u));   // 0x608
    }

    // 0x684-0xa58: the cells around the point.
    if (!outside)
    {
        uint side = raw_u(frame, 1032u);                // s14
        uint deep = raw_u(frame, 1036u);                // s15
        uint lv = uint(float(level));                   // 0x69c, 0x6c0
        P float z01 = mad(cz, 0.5f, 0.5f);              // v62
        P float y01 = mad(cy, 0.5f, 0.5f);              // v63
        P float x01 = mad(cx, 0.5f, 0.5f);              // v40
        RWBuffer<float4> grid = ResourceDescriptorHeap[view_slot(table0, 5408u)];
        P float fside = float(side);                    // v64
        P float fdeep = float(deep);                    // v65
        uint first = ((side * lv) * side) * deep;       // 0x6d4, 0x704, 0x728: v67
        P float fy = mad(fside, y01, -0.5f);            // v38
        P float fz = mad(fdeep, z01, -0.5f);            // v61
        P float bz = mad(-fdeep, z01, 0.5f);            // v68
        P float fx = mad(fside, x01, -0.5f);            // v66
        P float by = mad(-fside, y01, 0.5f);            // v69
        int iz = int(fz);                               // v39
        int iy = int(fy);                               // v38
        P float bx = mad(-fside, x01, 0.5f);            // v40
        int ix = int(fx);                               // v63
        int iz1 = iz + 1;                               // v61
        int iy1 = iy + 1;                               // v62
        P float dy0 = by + float(iy);                   // v64
        P float dz0 = bz + float(iz);                   // v65
        uint e0 = uint(iz) + first;                     // v66
        uint e1 = uint(iz1) + first;                    // v67
        P float dz1 = bz + float(iz1);                  // v68
        P float dy1 = by + float(iy1);                  // v69
        bool oy0 = side <= uint(iy);                    // 0x75c
        bool oz0 = deep <= uint(iz);                    // 0x768
        bool oz1 = deep <= uint(iz1);                   // 0x824
        bool oy1 = side <= uint(iy1);                   // 0x8dc
        [unroll]
        for (uint k = 0u; k < 2u; k += 1u)              // s20 = 0, 4
        {
            int ixk = int(k + uint(ix));                // 0x764: v70
            bool ox = side <= uint(ixk);                // 0x770
            P float dx = bx + float(ixk);               // 0x7ac
            uint col = (deep * uint(ixk)) * side;       // 0x7e8, 0x800
            if (!(oz0 || ox || oy0) && ((iz | ixk | iy) > -1))          // 0x774-0x794
                mark(grid, e0 + deep * uint(iy) + col, dx, dy0, dz0, nx, ny, nz);
            if (!(oz1 || ox || oy0) && ((iz1 | ixk | iy) > -1))         // 0x82c-0x84c
                mark(grid, e1 + deep * uint(iy) + col, dx, dy0, dz1, nx, ny, nz);
            if (!(oz0 || ox || oy1) && ((iz | ixk | iy1) > -1))         // 0x8e8-0x90c
                mark(grid, e0 + deep * uint(iy1) + col, dx, dy1, dz0, nx, ny, nz);
            if (!(oz1 || ox || oy1) && ((iz1 | ixk | iy1) > -1))        // 0x99c-0x9bc
                mark(grid, e1 + deep * uint(iy1) + col, dx, dy1, dz1, nx, ny, nz);
        }
    }

    // 0xa60-0xba0: the lane's flag words.
    uint lane_or = 0u;                                  // v38
    uint lane_and = 0xffffffffu;                        // v39
    [unroll]
    for (p = 0u; p < 4u; p += 1u)
    {
        uint b7 = b[p] & 7u;
        uint f = ((b[p] >> 1u) & 4u) | (b7 == 7u ? 2u : 0u) | ((b[p] & 3u) == 1u ? 1u : 0u) | (b7 == 3u ? 8u : 0u);
        lane_or |= f;
        lane_and &= (b7 == 7u) ? 45u : f;
    }

    // 0xc44-0xe8c: each pixel's depth to its place; the least of the four.
    RWTexture2D<float4> o_depth = ResourceDescriptorHeap[view_slot(table1, 320u)];
    uint2 place[4] = { uint2(x1 - 1u, y1), uint2(x1, y1), uint2(x1, y1 - 1u), uint2(x1 - 1u, y1 - 1u) };
    P float least = asfloat(0x4b189680u);               // 0xce8: 1e7
    [unroll]
    for (p = 0u; p < 4u; p += 1u)
    {
        bool flip = m[p] == 6u || ((b[p] & 7u) == 3u && m[p] == 5u);   // 0xc44-0xc60
        float sign = flip ? -1.0f : 1.0f;
        P float dp = d[p];                              // 0xc7c
        if (pushed[p])
        {
            P float den = mad(push[p], -gap[p], ca.z);  // 0xca0
            P float num = lmul(ca.z, gap[p]);           // 0xca8
            dp = mad(rcp_c(den), -num, far1);           // 0xcac, 0xcb0
        }
        P float outp = lmul(dp, sign);                  // 0xc78, 0xcb8
        o_depth[place[p]] = float4(outp, outp, outp, outp);
        least = fmin_c(least, dp);                      // 0xce8, 0xd7c, 0xe10, 0xe94
    }

    // 0xecc: the quad's least depth at (X, Y).
    RWTexture2D<float4> o_least = ResourceDescriptorHeap[view_slot(table1, 96u)];
    o_least[uint2(X, Y)] = float4(least, least, least, least);

    // 0xf54-0x116c: the greatest z among pixels with a depth, and the keys.
    bool none[4];
    [unroll]
    for (p = 0u; p < 4u; p += 1u)
        none[p] = 0.0f == d[p];                         // 0xf54-0xf6c
    P float zfar = fmax_c(fmax_c(none[1] ? 0.0f : z[1], none[2] ? 0.0f : z[2]), none[3] ? 0.0f : z[3]);   // 0xfa0
    zfar = fmax_c(none[0] ? 0.0f : z[0], zfar);         // 0xfb8
    uint spot = (((X << 1u) & 14u) << 8u) | ((Y << 1u) & 14u);          // 0xf74, 0xf94, 0xfc0
    uint key0 = spot | (f16_bits(z[0]) << 16u) | 1u;                    // 0x1054-0x106c
    uint key1 = spot | (f16_bits(z[1]) << 16u) | 0x101u;                // 0x1020-0x1038
    uint key2 = spot | (f16_bits(z[2]) << 16u) | 0x100u;                // 0xfec-0x1004
    uint key3 = spot | (f16_bits(z[3]) << 16u);                         // 0xfc0-0xfd4
    bool lg3 = 0.0f < d[3] || 0.0f > d[3];                              // 0xfbc
    uint kmin = min(min(min(none[0] ? 0xffffffffu : key0, none[1] ? 0xffffffffu : key1),
                        none[2] ? 0xffffffffu : key2), lg3 ? key3 : 0xffffffffu);   // 0x1078, 0x1084
    uint kmax = max(max(max(none[0] ? 0u : key0, none[1] ? 0u : key1), none[2] ? 0u : key2),
                    none[3] ? 0u : key3);                               // 0x1154, 0x116c

    // 0x13f0-0x1bc0: the lane's six flag bits.
    uint bits = 0u;                                     // v0
    if (!(0.0f >= d[0] && 0.0f >= d[1] && 0.0f >= d[2] && 0.0f >= d[3]))
    {
        float4 h4 = t_g.GatherGreen(gather_sampler, uv);                // 0x1448
        float h[4] = { h4.x, h4.y, h4.z, h4.w };                        // v21..v24
        P float wet = 0.0f;                             // v0
        if ((b[0] & 0x48u) == 0u)                       // 0x1440, 0x1458
        {
            float4 off = asfloat(table_cbv(list_word(table1, 352u), 12u));   // 0x1484: bytes 0xc0, 0xc4
            uint k0 = raw_u(frame, 524u);               // 0x148c: s16
            uint k1 = raw_u(frame, 528u);               // s17
            uint k2 = raw_u(frame, 532u);               // s18
            P float sx = px - off.x;                    // 0x14a0
            P float sy = py - off.y;                    // 0x14a4
            P float tu = mad(h16(k0 >> 16u), sx, h16(k1 >> 16u));       // 0x14b0
            P float tv = mad(h16(k0), sy, h16(k1));                     // 0x14b8
            Texture2D<float4> t_wet = ResourceDescriptorHeap[view_slot(table1, 32u)];
            float4 smp = t_wet.SampleLevel(sample_sampler, float2(tu, tv), 0.0f);   // 0x14c0
            P float w0 = asfloat(0xbdcccccdu) + smp.y;                  // 0x14d4
            w0 = sat(lmul(asfloat(0x3f8e38e4u), w0));                   // 0x14dc
            P float w1 = lmul(w0, smp.z);                               // 0x14e8
            wet = ((b[0] & 7u) == 4u) ? w1 : w0;                        // 0x14a8, 0x14ec
            wet = (((k2 >> 12u) & 1u) == 1u) ? wet : 0.0f;              // 0x14cc, 0x14f4-0x1500
        }
        [unroll]
        for (p = 0u; p < 4u; p += 1u)
        {
            P float amount = 0.0f;                      // v1, v10, v6, v6
            P float back = 0.0f;                        // v18, v6, v7, v8
            P bool changed = false;                     // v19, v17, v10, v7
            if (0.0f < d[p])                            // 0x151c
            {
                uint kf = raw_u(frame, 504u);           // 0x1524
                P float hs = sat_self(h[p]);            // 0x1538
                P float rc = rcp_c(mad(asfloat(0x3ef7c491u), 1.0f, -h16(kf >> 16u)));   // 0x154c, 0x1554
                float r = inf_bits(rc) ? asfloat(asuint(rc) & 0x7fffffffu) : rc;       // 0x1558-0x156c
                P float a0 = sat(lmul(r, asfloat(0xbca3d70au) + hs));                  // 0x1574, 0x1588
                amount = a0;                            // 0x15a0
                P float hh = h[p];                      // 0x15b0
                if ((b[p] & 8u) == 0u && ((b[p] & 0x47u) == 0x43u || (b[p] & 64u) == 0u))   // 0x157c-0x15b4
                {
                    P float neg = sat_self(-h[p]);      // 0x15bc
                    P float fade = sat(lmul(asfloat(0x41200000u), -hs) + 1.0f);        // 0x15c4
                    P float most = fmax_c(neg, wet);    // 0x15d0
                    P float cut = mad(-fade, most, hs); // 0x15d4
                    hh = med3_c(cut, -1.0f, 1.0f);      // 0x15dc
                    P float again = asfloat(0xbca3d70au) + sat_self(hh);               // 0x15e4, 0x15ec
                    amount = sat(lmul(r, again));       // 0x15f4
                }
                P float nb = asfloat(0xbca3d70au) + sat_self(-hh);      // 0x1600, 0x160c
                P float diff = a0 - amount;             // 0x1608
                changed = asfloat(0x3a83126fu) < abs(diff);             // 0x1614
                back = sat(lmul(asfloat(0x3f829cbcu), nb));             // 0x1620
            }
            if ((b[p] & 3u) == 1u && (m[p] == 29u || (m[p] - 21u) < 2u))   // 0x1640-0x1670
            {
                bits |= 16u;
                amount = 0.0f;
                back = 0.0f;
            }
            if (m[p] != 0u)                             // 0x1684, 0x16a8
                bits |= 32u;
            P bool much = asfloat(0x3ca3d70au) < amount;    // 0x1678, 0x1698
            P bool much_back = asfloat(0x3ca3d70au) < back; // 0x16b0
            if (much)
                bits |= 1u;
            if (changed || much_back)                   // 0x16a0-0x16d0
                bits |= 4u;
        }
    }

    g_least[t] = asuint(least);
    g_zmin[t] = asuint(zmin);
    g_zmax[t] = asuint(zmax);
    g_zfar[t] = asuint(zfar);
    g_kmin[t] = kmin;
    g_kmax[t] = kmax;
    g_or[t] = lane_or;
    g_and[t] = lane_and;
    g_some[t] = (none[0] && none[1] && none[2] && none[3]) ? 0u : 1u;
    g_bits[t] = bits;

    GroupMemoryBarrierWithGroupSync();          // every thread's ten dwords before the folds

    // 0xee0-0xf44: the least depth of 2 x 2 quads, as unsigned words under the largest float.
    if (((lx | ly) & 1u) == 0u)
    {
        uint q = min(min(min(min(0x7f7fffffu, g_least[t]), g_least[t + 1u]), g_least[t + 8u]), g_least[t + 9u]);
        float qf = asfloat(q);
        RWTexture2D<float4> o_quarter = ResourceDescriptorHeap[view_slot(table1, 160u)];
        o_quarter[uint2(X >> 1u, Y >> 1u)] = float4(qf, qf, qf, qf);
    }

    // 0x113c-0x13e8 and 0x1bc8-0x1c2c: the tile's stores, by thread 0 (x = y = 0).
    if (t == 0u)
    {
        P float tmin = asfloat(g_zmin[0]);
        P float tmax = asfloat(g_zmax[0]);
        P float tfar = asfloat(g_zfar[0]);
        uint tkmin = g_kmin[0];
        uint tkmax = g_kmax[0];
        uint t_or = g_or[0];
        uint t_and = g_and[0];
        uint t_some = g_some[0];
        uint t_bits = g_bits[0];
        for (uint j = 1u; j < 64u; j += 1u)
        {
            tmin = fmin_c(tmin, asfloat(g_zmin[j]));
            tmax = fmax_c(tmax, asfloat(g_zmax[j]));
            tfar = fmax_c(tfar, asfloat(g_zfar[j]));
            tkmin = min(tkmin, g_kmin[j]);
            tkmax = max(tkmax, g_kmax[j]);
            t_or |= g_or[j];
            t_and &= g_and[j];
            t_some |= g_some[j];
            t_bits |= g_bits[j];
        }
        uint2 tile = uint2(group.x, group.y);
        uint flags = (((t_and & 32u) != 0u) ? 2u : (t_and & 15u)) | (t_or << 4u);   // 0x1318-0x1354
        float far_out = (t_some == 0u) ? raw_f(view, 56u) : tfar;                     // 0x1368, 0x1384
        float keys = asfloat((tkmax & 0xffffu) | (tkmin << 16u));                     // 0x1390-0x13b0
        float ff = asfloat(flags);
        RWTexture2D<float4> o_bounds = ResourceDescriptorHeap[view_slot(table1, 64u)];
        RWTexture2D<float4> o_far = ResourceDescriptorHeap[view_slot(table1, 224u)];
        RWTexture2D<float4> o_keys = ResourceDescriptorHeap[view_slot(table1, 256u)];
        RWTexture2D<float4> o_flags = ResourceDescriptorHeap[view_slot(table1, 128u)];
        o_bounds[tile] = float4(tmin, tmax, 0.0f, 0.0f);                              // 0x13a8
        o_far[tile] = float4(far_out, far_out, far_out, far_out);                     // 0x13b4
        o_keys[tile] = float4(keys, keys, keys, keys);                                // 0x13dc
        o_flags[tile] = float4(ff, ff, ff, ff);                                       // 0x13e4
        RWTexture2D<uint> o_bits = ResourceDescriptorHeap[view_slot(table1, 192u)];
        InterlockedOr(o_bits[uint2((X >> 4u) & 0x7ffffffu, (Y >> 4u) & 0x7ffffffu)], t_bits);   // 0x1c2c
    }
}
