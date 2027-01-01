// geneva (24 Dec 2026): the triangles of the title's models, made by one program for all of them (native.rs). The compiled
// ones beside this file were made with:
//   dxc -T cs_6_6 -E places  -Fo places.compute.dxil  native.hlsl
//   dxc -T cs_6_6 -E corners -Fo corners.compute.dxil native.hlsl
//   dxc -T cs_6_6 -E trees   -Fo trees.compute.dxil   native.hlsl

cbuffer Numbers : register(b0) {
    uint entries_from; // the first of the entries this dispatch is for
    uint at_groups;    // byte, in `groups` or `pool`, of what each group is for: the entry, the group's number in its draw
    uint at_counts;    // byte in `pool`: groups asked for, records refused, draws without room, then a dispatch's three; then six of
                       // `trees`: see there
    uint at_indices;   // byte in `pool` of the indices of group 0
    uint group_from;   // the groups before the first the card places
    uint group_most;   // the groups there is room for
};
// An entry, one draw, is eight words:
//   0  bits 0-2 the kind of program, 3 its groups are known, 4-5 the buffer of its record, 6 it is for `trees` too, 8-27 the heap
//      slot of its tables' lists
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

// ---- The far trees of a draw, near to far (`near_first`) ----
//
// Each is a flat card of two triangles, sixteen cards a copy of the model; which tree a card shows stands in a list that the
// title's culling fills in the order its lanes end, not by distance. The hardware leaves a hidden pixel out only where what
// hides it has been drawn before. So `corners` makes the draw's triangles as ever, and then this puts the same ones into the
// same place again, the nearest tree's first: one group a draw, a counting sort by how far a tree stands along the view, in
// steps of a 1,024th of the box that the title keeps the draw's trees in.
//
// A draw that is not of this shape stays as `corners` left it. What the title's lists say of the trees decides the order
// alone: every card of every copy is drawn once whatever they say, also where one is read too early or changes meanwhile.
static const uint SORTERS = 512;
static const uint CARDS = 16;
static const uint STEPS = 1024;
static const uint RUN = 32;
// What a card takes of its draw's room: its six corners, and behind all of those its step while the sort runs. A group of two
// copies has 32 cards and room for 54 such.
static const uint CARD_BYTES = 24;

groupshared uint steps[STEPS];     // how many cards stand at each step; then, where the next of them goes
groupshared uint runs[STEPS / RUN]; // how many cards stand at each run of steps
groupshared uint3 cards[CARDS];    // the two triangles of a card of the model, three times seven bits each, and its number in the list
groupshared uint odd;              // not 0: the model is not made of such cards
groupshared uint asked;            // the draw's cards, as one lane read how many copies the title's list has

// The word at byte `at` of what the entry at byte `entry` of a draw's lists names: a heap slot, and a byte in that buffer.
uint named(ByteAddressBuffer lists, uint entry, uint at) {
    uint2 e = lists.Load2(entry);
    ByteAddressBuffer buffer = ResourceDescriptorHeap[e.x];
    return buffer.Load(e.y + at);
}

// Of the box the title keeps a draw's trees in: its sides along the numbers of the view's matrix that give a position its w,
// which is how far it stands; and the w of its nearest corner.
float3 box_of(ByteAddressBuffer lists, uint models, uint draws, out float front) {
    uint box = named(lists, draws + 712, named(lists, models + 8, 20) * 48 + 8) >> 16;
    uint2 boxes = lists.Load2(draws + 232), view = lists.Load2(models + 56);
    ByteAddressBuffer all_boxes = ResourceDescriptorHeap[boxes.x];
    ByteAddressBuffer matrices = ResourceDescriptorHeap[view.x];
    float3 row = asfloat(uint3(matrices.Load(view.y + 364), matrices.Load(view.y + 380), matrices.Load(view.y + 396)));
    float3 along = asfloat(all_boxes.Load3(boxes.y + box * 64 + 12)) * row;
    // (The view's own place: three numbers, and in the halves of a word how many times 32 go to the first two.)
    uint4 eye = matrices.Load4(view.y + 208);
    float3 corner = asfloat(all_boxes.Load3(boxes.y + box * 64)) - asfloat(eye.xyz) - float3(32 * (int2(eye.w << 16, eye.w) >> 16), 0);
    front = dot(corner, row) + dot(min(along, 0), 1) + asfloat(matrices.Load(view.y + 412));
    return along;
}

// For the log, of a draw put in order, number `group` of these: how deep its box is along the view; and whether it stands wholly
// in front of the draw before it, where that has trees too and is of the same view. Such draws come far to near themselves.
void tell(uint group, ByteAddressBuffer lists, uint models, float front, float deep) {
    pool.InterlockedAdd(at_counts + 36, uint(min(deep, 65535)));
    if (group == 0) {
        return;
    }
    uint i = groups.Load(at_groups + group * 4 - 4);
    uint4 a = entries.Load4(i * 32);
    if (pool.Load(entries.Load(i * 32 + 24)) == 0) {
        return;
    }
    ByteAddressBuffer theirs = ResourceDescriptorHeap[a.x >> 8];
    if (any(theirs.Load2(a.z - 24 + 56) != lists.Load2(models + 56))) {
        return;
    }
    float before;
    box_of(theirs, a.z - 24, a.w - 688, before);
    pool.InterlockedAdd(at_counts + 40, 1);
    pool.InterlockedAdd(at_counts + 44, front + deep < before ? 1 : 0);
}

// `entries_from` is not used; `at_groups` is the byte, in `groups`, of the numbers of the entries this is for. Its counts, from
// byte 24 of `at_counts`: the draws put in order, their cards, the draws of trees left as they were, and the three of `tell`.
[numthreads(SORTERS, 1, 1)]
void trees(uint group : SV_GroupID, uint lane : SV_GroupIndex) {
    uint i = groups.Load(at_groups + group * 4);
    uint4 a = entries.Load4(i * 32);
    uint args = entries.Load(i * 32 + 24);
    // (As `places` gave them: the draw's groups, and the byte its triangles begin at. A draw of none names nothing to read.)
    uint x = pool.Load(args) / (LANES * 3);
    uint room = at_indices + pool.Load(args + 8) * 4;
    if (x == 0) {
        return;
    }
    ByteAddressBuffer lists = ResourceDescriptorHeap[a.x >> 8];
    uint models = a.z - 24, draws = a.w - 688;

    // The model, one meshlet; and how many copies of it there are, as `triangle_of` has them.
    uint2 m = lists.Load2(a.z);
    ByteAddressBuffer model = ResourceDescriptorHeap[m.x];
    uint2 head = model.Load2(m.y), d = model.Load2(m.y + 12);
    uint nv = (d.x & 127) + 1, np = ((d.x >> 7) & 127) + 1;
    uint k = a.y >> 29, copies = x;
    [branch] if (k != 0) {
        uint word = (a.y & 0x08000000) != 0 ? named(lists, a.w, (a.y << 2) & 0x1ffffffc) : 0;
        copies = min(word >> 15, x << k);
    }
    bool shaped = (head.x & 0x1ffff) == 1 && np == 2 * CARDS && k < 2 && (nv << k) <= LANES;

    for (uint e = lane; e < STEPS; e += SORTERS) {
        steps[e] = 0;
    }
    // (One lane says it for all: the list is the title's memory, and lanes that read two numbers of copies there would put
    // their cards over one another's.)
    if (lane == 0) {
        odd = 0;
        asked = shaped ? copies * CARDS : 0;
    }
    GroupMemoryBarrierWithGroupSync();
    if (lane < CARDS) {
        uint2 t = model.Load2(m.y + 28 + ((((d.x << 1) & 65536) | (d.y >> 16)) + lane * 2) * 4) & 0x1fffff;
        uint vertices = 28 + head.y * 4 + (((d.x << 2) & 65536) | (d.y & 65535)) * 2;
        uint card = 0;
        bool one = true;
        [unroll] for (uint c = 0; c < 6; c++) {
            uint corner = (t[c / 3] >> (c % 3 * 7)) & 127, at = vertices + corner * 2;
            uint vertex = (model.Load(m.y + (at & ~3u)) >> ((at & 2) * 8)) & 65535;
            card = c == 0 ? vertex >> 2 : card;
            one = one && corner < nv && vertex >> 2 == card;
        }
        cards[lane] = uint3(t, card);
        if (!one) {
            InterlockedOr(odd, 1);
        }
    }
    GroupMemoryBarrierWithGroupSync();
    uint n = odd == 0 ? asked : 0;
    uint kept = room + n * CARD_BYTES;

    // How far a tree stands: its place in the box of the draw's trees (three times sixteen bits of each side), along the view.
    // What is the same for all of them is left out.
    float front;
    float3 along = box_of(lists, models, draws, front);
    float nearest = dot(min(along, 0), 1), deep = dot(abs(along), 1);
    uint2 shown = lists.Load2(models + 40), stand = lists.Load2(models + 16);
    ByteAddressBuffer all_shown = ResourceDescriptorHeap[shown.x];
    ByteAddressBuffer all_trees = ResourceDescriptorHeap[stand.x];
    for (uint j = lane; j < n; j += SORTERS) {
        uint tree = all_shown.Load(shown.y + (j - j % CARDS + cards[j % CARDS].z) * 4) & 65535;
        uint2 q = all_trees.Load2(stand.y + tree * 16);
        float way = dot(float3(q.x & 65535, q.x >> 16, q.y & 65535), along) / 65535;
        uint step = min(uint(saturate((way - nearest) / deep) * STEPS), STEPS - 1);
        // (Kept and not worked out again: a card must be counted and placed at the same step, or two share a place.)
        pool.Store(kept + j * 4, step);
        InterlockedAdd(steps[step], 1);
    }
    GroupMemoryBarrierWithGroupSync();

    // From how many cards stand at each step to where the first of them goes.
    if (lane < STEPS / RUN) {
        uint sum = 0;
        for (uint e = 0; e < RUN; e++) {
            sum += steps[lane * RUN + e];
        }
        runs[lane] = sum;
    }
    GroupMemoryBarrierWithGroupSync();
    if (lane < STEPS / RUN) {
        uint next = 0;
        for (uint r = 0; r < lane; r++) {
            next += runs[r];
        }
        for (uint e = 0; e < RUN; e++) {
            uint here = steps[lane * RUN + e];
            steps[lane * RUN + e] = next;
            next += here;
        }
    }
    AllMemoryBarrierWithGroupSync();

    for (uint j = lane; j < n; j += SORTERS) {
        uint to;
        InterlockedAdd(steps[pool.Load(kept + j * 4) & (STEPS - 1)], 1, to);
        uint copy = j / CARDS, first = (copy >> k) * LANES + (copy & ((1u << k) - 1)) * nv;
        uint3 c = cards[j % CARDS];
        pool.Store3(room + to * CARD_BYTES, uint3(c.x & 127, (c.x >> 7) & 127, c.x >> 14) + first);
        pool.Store3(room + to * CARD_BYTES + 12, uint3(c.y & 127, (c.y >> 7) & 127, c.y >> 14) + first);
    }
    // (The draw ends behind its last card; what follows there is no triangle. And the counts for the log.)
    if (lane == 0 && copies != 0) {
        [branch] if (n != 0) {
            pool.Store(args, n * 6);
            pool.InterlockedAdd(at_counts + 24, 1);
            pool.InterlockedAdd(at_counts + 28, n);
            tell(group, lists, models, front, deep);
        } else {
            pool.InterlockedAdd(at_counts + 32, 1);
        }
    }
}
