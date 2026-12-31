// geneva (24 Dec 2026): the triangles of the title's models, made by one program for all of them (native.rs). The compiled
// ones beside this file were made with:
//   dxc -T cs_6_6 -E places  -Fo places.compute.dxil  native.hlsl
//   dxc -T cs_6_6 -E corners -Fo corners.compute.dxil native.hlsl

cbuffer Numbers : register(b0) {
    uint entries_from; // the first of the entries this dispatch is for
    uint at_groups;    // byte, in `groups` or `pool`, of what each group is for: the entry, the group's number in its draw
    uint at_counts;    // byte in `pool`: groups asked for, records refused, draws without room, then a dispatch's three
    uint at_indices;   // byte in `pool` of the indices of group 0
    uint group_from;   // the groups before the first the card places
    uint group_most;   // the groups there is room for
};
// An entry, one draw, is eight words:
//   0  bits 0-2 the kind of program, 3 its groups are known, 4-5 the buffer of its record, 8-27 the heap slot of its tables' lists
//   1  the title's flags of the draw
//   2  the byte, in its lists, of the model's data; 3 of the numbers of its copies; 4 of the scene's lists
//   5  its groups, or the byte of its record
//   6  the byte in `pool` its draw's five numbers go to
//   7  the number of its first group, where its groups are known
ByteAddressBuffer entries : register(t0);
ByteAddressBuffer groups : register(t1);
ByteAddressBuffer record0 : register(t2);
ByteAddressBuffer record1 : register(t3);
ByteAddressBuffer record2 : register(t4);
ByteAddressBuffer record3 : register(t5);
RWByteAddressBuffer pool : register(u0);

static const uint LANES = 128;
static const uint GROUP_BYTES = LANES * 12;
// The groups of a record at the most (the largest of the title's seen has 2,061): a broken one would take all the room.
static const uint LARGEST = 4096;

groupshared uint placed_groups;
groupshared uint placed_from;

// One group a draw: where its triangles go, and its numbers for the draw. The card itself says how many groups a draw with a
// record has.
[numthreads(64, 1, 1)]
void places(uint n : SV_GroupID, uint lane : SV_GroupIndex) {
    uint i = entries_from + n;
    uint4 b = entries.Load4(i * 32 + 16);
    if (lane == 0) {
        uint a = entries.Load(i * 32);
        uint x = b.y, from = b.w;
        bool known = (a & 8) != 0;
        if (!known) {
            uint3 r;
            switch ((a >> 4) & 3) {
                case 0: r = record0.Load3(b.y); break;
                case 1: r = record1.Load3(b.y); break;
                case 2: r = record2.Load3(b.y); break;
                default: r = record3.Load3(b.y); break;
            }
            x = r.y == 0 || r.z == 0 ? 0 : r.x;
            if (x > LARGEST) {
                x = 0;
                pool.InterlockedAdd(at_counts + 4, 1);
            }
            if (x != 0) {
                pool.InterlockedAdd(at_counts, x, from);
                from += group_from;
                if (from + x > group_most) {
                    x = 0;
                    pool.InterlockedAdd(at_counts + 8, 1);
                } else {
                    pool.InterlockedMax(at_counts + 12, from + x - group_from);
                }
            }
        }
        pool.Store4(b.z, uint4(x * LANES * 3, 1, from * LANES * 3, 0));
        pool.Store(b.z + 16, 0);
        placed_groups = known ? 0 : x;
        placed_from = from;
    }
    GroupMemoryBarrierWithGroupSync();
    uint x = placed_groups, from = placed_from - group_from;
    for (uint g = lane; g < x; g += 64) {
        pool.Store2(at_groups + (from + g) * 8, uint2(i, g));
    }
}

// The three corners of the triangle lane `lane` of group `g` of a draw makes; false: it makes none.
bool triangle_of(uint4 a, uint global, uint g, uint lane, out uint3 corners) {
    corners = 0;
    uint family = a.x & 7, flags = a.y;
    ByteAddressBuffer lists = ResourceDescriptorHeap[a.x >> 8];
    uint2 m = lists.Load2(a.z);
    ByteAddressBuffer model = ResourceDescriptorHeap[m.x];
    uint head = model.Load(m.y), count = head & 0x1ffff;
    // (Several copies of a small model in one group: 2 to the power k.)
    uint k = family >= 3 ? flags >> 29 : 0;
    uint first = g, x = g, copy = 0;
    [branch] if (k != 0) {
        uint h = model.Load(m.y + 12);
        first = g << k;
        x = first + lane / ((h & 127) + 1);
        copy = lane / (((h >> 7) & 127) + 1);
    }
    uint word = 0;
    bool given = (flags & 0x08000000) != 0 && (family == 3 ? k != 0 : family == 4 && (flags & 0x10000000) != 0);
    [branch] if (given) {
        uint2 c = lists.Load2(a.w);
        ByteAddressBuffer copies = ResourceDescriptorHeap[c.x];
        word = copies.Load(((flags << 2) & 0x1ffffffc) + c.y);
    }
    uint n = min(first + (1u << k), word >> 15) - first;
    int id = -1;
    [branch] if (family != 1 && family != 3 && (flags & 0x10000000) != 0) {
        [branch] if (family == 4 && (flags & 0x08000000) != 0) {
            [branch] if ((word & 32767) != 32767) {
                uint2 c = lists.Load2(global);
                ByteAddressBuffer scene = ResourceDescriptorHeap[c.x];
                uint slot = min(scene.Load(c.y + 2040) & 0x7ffffff, 606782);
                Buffer<float4> ids = ResourceDescriptorHeap[slot];
                id = asint(ids[((word & 32767) << 4) + (k != 0 ? min((word >> 15) - 1, x) : x)].x);
            }
        } else {
            Buffer<float4> ids = ResourceDescriptorHeap[flags & 1023];
            id = asint(ids[((flags >> 6) & 0x1ffff0) + x].x);
        }
        // (The programs that ask the scene's lists take a number below zero for none.)
        id = family != 4 || id > -1 ? id & 0xffff : -1;
    }
    if (id < 0) {
        id = family < 2 ? (g < count ? g : 0) : (count != 0 ? x % count : x);
    }
    uint2 d = model.Load2(m.y + min((uint(id) << 4) + 12, 0x7fff0000));
    uint nv = (d.x & 127) + 1, np = ((d.x >> 7) & 127) + 1;
    uint own = lane, before = 0, nv_all = nv, np_all = np;
    if (k != 0) {
        own = lane - np * copy;
        before = nv * copy;
        nv_all = n * nv;
        np_all = n * np;
    }
    if (lane >= np_all || nv_all == 0 || nv_all > LANES || np_all > LANES) {
        return false;
    }
    uint from = ((d.x << 1) & 65536) | (d.y >> 16);
    uint v = model.Load(m.y + min(((own + from) << 2) + (((head << 4) & 0x1ffff0) | 12), 0x7fff0000));
    corners = uint3(v & 127, (v >> 7) & 127, (v >> 14) & 127) + before;
    return all(corners < nv_all);
}

// The indices of one group of a draw: three a lane, the group's first corner three times where it makes no triangle.
[numthreads(LANES, 1, 1)]
void corners(uint group : SV_GroupID, uint lane : SV_GroupIndex) {
    uint2 which = groups.Load2(at_groups + group * 8);
    uint4 a = entries.Load4(which.x * 32);
    uint global = entries.Load(which.x * 32 + 16);
    uint3 c;
    bool is = triangle_of(a, global, which.y, lane, c);
    uint first = which.y * LANES;
    pool.Store3(at_indices + (group_from + group) * GROUP_BYTES + lane * 12, is ? c + first : first.xxx);
}
