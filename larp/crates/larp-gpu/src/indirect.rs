//! Indirect execution's arguments, bounded before the GPU reads them. The
//! title's own compute passes write most of them; a pass we drop or
//! translate wrongly leaves whatever the memory held, and a draw of four
//! billion vertices or a dispatch past the host's limits runs until the
//! host resets the display driver. So active records are copied and clamped
//! on the GPU into a device-local scratch buffer, just before execution, by a
//! compute shader of ours (HLSL compiled by the system's compiler; a 5.1
//! shader with its root signature inside), leaving the title's argument and
//! count buffers untouched.
//!
//! Each clamp of a recording writes a place of the list's scratch buffer
//! of its own (`HostList::indirect_slot`), which stays in the common state
//! as the host copies do: what orders the record's write before the
//! clamp's read is the title's barrier to execute-indirect, widened to the
//! clamp's compute read (`crate::barriers` `Read::widen`), and the clamp's
//! write before the fetch one global barrier after it
//! (`crate::barriers::Wait::ClampAfter`). The budget's words are touched
//! by atomics only (in the source below), between clamps unordered. The
//! executions that read the scratch record no barrier of their own.
//!
//! When a count buffer is given, threads at or past `min(max, count)` return
//! immediately without charging the list's budget or reading uninitialized
//! tail slots. Each list has a budget (2^27 vertex instances or threads,
//! groups counted as 64 threads, mesh groups as 128): active records past it
//! run empty, saturating without 32-bit wraparound so a list of thousands of
//! garbage records cannot run for seconds either.
//!
//! shortcut: the bounds (2^24 vertices, 2^26 vertex instances, 65,535
//! groups per dimension and 2^20 per dispatch, one-dimensional mesh
//! dispatches, the budget) cut legitimate work beyond them; raise them if
//! the title needs more.

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::s;

use crate::host::{HostList, host};

// Written for both compilers `D3DCompile` may be: Microsoft's and, under
// Wine, vkd3d-shader's, which lacks `ByteAddressBuffer`/`RWByteAddressBuffer`
// methods, `[allow_uav_condition]`, and embedded `[RootSignature(...)]`.
// Root SRVs/UAVs take structured word buffers identically.
const SOURCE: &str = r#"
cbuffer Record : register(b0) {
    uint kind;
    uint stride;
    uint records;
    uint args_offset;
    // Bit 0: a count buffer bounds the records. Bit 2: one dispatch,
    // written as SPLIT records of at most 65,535 groups in x each. Bit 3:
    // the check below.
    uint has_count;
    // (In the check: the program's tag.)
    uint count_offset;
};
StructuredBuffer<uint> src_args : register(t0);
StructuredBuffer<uint> count_buf : register(t1);
RWStructuredBuffer<uint> dst_args : register(u0);
// The list's work so far (vertex instances, threads): past the budget,
// records run empty.
RWStructuredBuffer<uint> budget : register(u1);
static const uint BUDGET = LIST_BUDGET;
// Groups of one dispatch; more run empty.
static const uint GROUPS = MOST_GROUPS;
static const uint SPLIT = 2;
// geneva (Intel port): the most groups in x of a dispatch that is one-dimensional by its
// program (bit 4 of has_count); a record that asks more runs empty.
static const uint ONE_D = ONE_D_GROUPS;
// Each group charges the budget once: the costs of its records go here,
// one thread charges their sum, saturating as each record would in lane
// order, and every thread then reads whether its own record fitted. A
// compare and swap per record, 64 threads racing for one word, cost a
// round for each record, and in memory the CPU maps (where the
// budget was) every atomic crosses the bus on a card of its own.
#ifndef SINGLE_CHARGE
groupshared uint costs[64];
groupshared uint fits[64];
groupshared uint largest_asked;
groupshared uint all_asked;
#endif
#ifdef SINGLE_RECORD
[numthreads(1, 1, 1)]
#else
[numthreads(64, 1, 1)]
#endif
void main(uint3 id : SV_DispatchThreadID, uint gi : SV_GroupIndex) {
    uint eff_count = records;
    // Bit 3: the check of one dispatch record executed as made (one group,
    // diagnostics): budget word 7 counts a record that asks more than
    // 65,535 groups in a dimension, word 8 takes the largest x, word 9 the
    // tag of a program whose record did. No record is active then: nothing
    // else is charged or written.
    if ((has_count & 8u) != 0) {
        if (id.x == 0) {
            uint at = args_offset / 4u;
            uint3 given = uint3(src_args[at], src_args[at + 1u], src_args[at + 2u]);
            uint was;
            if (max(given.x, max(given.y, given.z)) > 65535u) {
                InterlockedAdd(budget[7], 1u, was);
                InterlockedMax(budget[9], count_offset, was);
            }
            InterlockedMax(budget[8], given.x, was);
        }
        eff_count = 0;
    }
    bool split = (has_count & 4u) != 0;
    if ((has_count & 1u) != 0) {
        eff_count = min(eff_count, count_buf[count_offset / 4u]);
    }
    // Threads past the records take part in the group's charge (cost 0)
    // and store nothing.
    bool active = id.x < eff_count;
    uint stride_words = stride / 4u;
    uint src_at = (args_offset / 4u) + id.x * stride_words;
    uint dst_at = id.x * stride_words;
    uint rkind = kind;
    uint cost = 0;
    uint asked = 0;
    // geneva (Intel port): the groups in x a one-dimensional dispatch asked past ONE_D (0: none).
    uint cut_x = 0;
    // The groups a dispatch asked in all past GROUPS (0: none; 4,294,967,295: that or more).
    uint cut_all = 0;
    uint2 draw_counts = uint2(0, 0);
    uint3 groups = uint3(0, 0, 0);
    #ifndef SINGLE_CHARGE
    if (gi == 0) {
        largest_asked = 0;
        all_asked = 0;
    }
    #endif
    if (active && rkind <= 1) {
        // Draws: vertex or index count, then instances.
        uint2 want = uint2(src_args[src_at], src_args[src_at + 1u]);
        uint count = min(want.x, 1u << 24);
        uint instances = min(want.y, (1u << 26) / max(count, 1u));
        cost = count * instances;
        draw_counts = uint2(count, instances);
    } else if (active && rkind == 2) {
        uint3 given = uint3(src_args[src_at], src_args[src_at + 1u], src_args[src_at + 2u]);
        uint3 g = min(given, uint3(65535u, 65535u, 65535u));
        // In parts: one dimension, and not the garbage of an argument
        // nothing wrote.
        if (split && g.y <= 1u && g.z <= 1u && given.x <= SPLIT * 65535u) {
            g.x = given.x;
        }
        // A dimension past what the host allows (65,535; in parts, twice that in x) is no record of
        // the title's: nothing wrote it. Trimmed to the limit it would still run, 65,535 groups of
        // whatever program it names, which a slow card does not finish in time. It runs empty.
        if (given.x > g.x || given.y > 65535u || given.z > 65535u) {
            cut_all = 0xffffffffu;
            g = uint3(0, 0, 0);
        }
        // x * y fits 32 bits; the whole count may not.
        if (g.z != 0 && g.x * g.y > GROUPS / g.z) {
            cut_all = (g.x * g.y > 0xffffffffu / g.z) ? 0xffffffffu : g.x * g.y * g.z;
            g = uint3(0, 0, 0);
        }
        // geneva (Intel port): bit 4: the dispatch of a program that takes its first group's
        // number, one-dimensional, its count a part of the screen's tiles by its writer's
        // arithmetic. More than ONE_D groups is not what its writer made (a pass dropped or
        // translated wrongly left what the memory held), and on an integrated card 65,535
        // groups of a lighting program run until the host resets the device: empty.
        if ((has_count & 16u) != 0 && given.x > ONE_D) {
            g = uint3(0, 0, 0);
            cut_x = given.x;
        }
        cost = g.x * g.y * g.z * 64u;
        groups = g;
    } else if (active) {
        // Mesh dispatches: the console's are one-dimensional.
        uint3 given = uint3(src_args[src_at], src_args[src_at + 1u], src_args[src_at + 2u]);
        asked = given.x;
        uint3 g = uint3(min(given.x, 65535u), min(given.y, 1u), min(given.z, 1u));
        // As for a dispatch: more groups than the host allows is a record nothing wrote, and it
        // runs empty, not as 65,535 groups of a mesh program.
        if (given.x > 65535u) {
            cut_all = 0xffffffffu;
            g = uint3(0, 0, 0);
        }
        cost = g.x * g.y * g.z * 128u;
        groups = g;
    }
    #ifdef SINGLE_CHARGE
    // A block carries one requested record and cached neighbours. Clamp every
    // argument above. Only the requested lane spends budget and contributes
    // statistics, so there is no prefix scan or inter-lane dependency here.
    if (!active) return;
    bool over = false;
    if (id.x == 0u) {
        if (cost != 0u) {
            uint before;
            InterlockedOr(budget[0], 0u, before);
            while (before < BUDGET) {
                uint next = cost >= BUDGET - before ? BUDGET : before + cost;
                uint prior;
                InterlockedCompareExchange(budget[0], before, next, prior);
                if (prior == before) break;
                before = prior;
            }
            over = before >= BUDGET || cost > BUDGET - before;
        }
        if (rkind > 2u) {
            uint ignored;
            InterlockedMax(budget[1], asked, ignored);
            InterlockedAdd(budget[2], min(asked, 1u << 24), ignored);
        }
    }
    #else
    costs[gi] = cost;
    GroupMemoryBarrierWithGroupSync();
    if (active && rkind > 2) {
        // Diagnostics, in the budget buffer's next words (below): the
        // largest group count a mesh record asked for, and the groups
        // asked in all.
        uint was;
        InterlockedMax(largest_asked, asked, was);
        InterlockedAdd(all_asked, min(asked, 1u << 24), was);
    }
    // The group's own records: none for a group past a count buffer's
    // count (an execution may ask for thousands and count a few), which
    // touches the budget not at all, as its threads did not before.
    uint first = id.x - gi;
    uint n = eff_count > first ? min(64u, eff_count - first) : 0u;
    if (gi == 0 && n > 0) {
        // What the records charge, from `before` on, in lane order: a
        // record that does not fit whole runs empty and takes the rest.
        // Only the group's own records are walked.
        uint before;
        InterlockedOr(budget[0], 0, before);
        while (before < BUDGET) {
            uint next = before;
            for (uint j = 0; j < n; j++) {
                uint c = costs[j];
                if (c > 0 && next < BUDGET) {
                    next = (BUDGET - next <= c) ? BUDGET : (next + c);
                }
            }
            if (next == before) break;
            uint prev;
            InterlockedCompareExchange(budget[0], before, next, prev);
            if (prev == before) break;
            before = prev;
        }
        uint at = before;
        for (uint k = 0; k < n; k++) {
            uint c = costs[k];
            uint fit = 1;
            if (c > 0) {
                fit = (at < BUDGET && BUDGET - at >= c) ? 1u : 0u;
                at = (at >= BUDGET || BUDGET - at <= c) ? BUDGET : (at + c);
            }
            fits[k] = fit;
        }
    }
    GroupMemoryBarrierWithGroupSync();
    if (gi == 0 && n > 0) {
        uint was;
        InterlockedMax(budget[1], largest_asked, was);
        InterlockedAdd(budget[2], all_asked, was);
    }
    if (!active) {
        return;
    }
    bool over = fits[gi] == 0;
    #endif
    #ifdef SINGLE_CHARGE
    if (id.x == 0u)
    #endif
    {
        // Diagnostics, budget words 5 and 6: the records whose counts
        // leave here other than the title wrote them (5), all (6).
        bool changed;
        if (rkind <= 1) {
            uint2 out2 = over ? uint2(0, 0) : draw_counts;
            changed = out2.x != src_args[src_at] || out2.y != src_args[src_at + 1u];
        } else {
            uint3 out3 = over ? uint3(0, 0, 0) : groups;
            changed = out3.x != src_args[src_at] || out3.y != src_args[src_at + 1u] || out3.z != src_args[src_at + 2u];
        }
        uint noted;
        InterlockedAdd(budget[6], 1u, noted);
        if (changed) {
            InterlockedAdd(budget[5], 1u, noted);
        }
        // geneva (Intel port): budget words 10 to 12: the one-dimensional dispatches run empty
        // for asking more than ONE_D groups, the most one asked, and the tag of a program one of
        // them was of (in count_offset: such a record has no count buffer).
        if (cut_x != 0) {
            // Count requested GatherCopy cuts independently of the per-list max tag.
            // Nested in the requested-lane test for both block implementations.
            if (count_offset == 0xcfd83392u) {
                InterlockedAdd(budget[3], 1u, noted);
                InterlockedMax(budget[4], cut_x, noted);
            }
            InterlockedAdd(budget[10], 1u, noted);
            InterlockedMax(budget[11], cut_x, noted);
            InterlockedMax(budget[12], count_offset, noted);
        }
        // Budget words 13 to 15: the dispatches and mesh dispatches run empty for asking more than
        // GROUPS groups in all or more than the host allows in a dimension, the most one asked,
        // and the records run empty because the list's budget was spent.
        if (cut_all != 0) {
            InterlockedAdd(budget[13], 1u, noted);
            InterlockedMax(budget[14], cut_all, noted);
        }
        if (over) {
            InterlockedAdd(budget[15], 1u, noted);
        }
    }
    if (rkind <= 1) {
        if (over) {
            draw_counts = uint2(0, 0);
        }
        dst_args[dst_at] = draw_counts.x;
        dst_args[dst_at + 1u] = draw_counts.y;
        for (uint off = 2u; off < stride_words; off += 1u) {
            dst_args[dst_at + off] = src_args[src_at + off];
        }
    } else {
        if (over) {
            groups = uint3(0, 0, 0);
        }
        if (split) {
            for (uint part = 0; part < SPLIT; part++) {
                uint before = part * 65535u;
                uint x = groups.x > before ? min(groups.x - before, 65535u) : 0u;
                dst_args[dst_at + part * 3u] = x;
                dst_args[dst_at + part * 3u + 1u] = groups.y;
                dst_args[dst_at + part * 3u + 2u] = groups.z;
            }
            return;
        }
        dst_args[dst_at] = groups.x;
        dst_args[dst_at + 1u] = groups.y;
        dst_args[dst_at + 2u] = groups.z;
        for (uint off = 3u; off < stride_words; off += 1u) {
            dst_args[dst_at + off] = src_args[src_at + off];
        }
    }
}
"#;

struct Clamp {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Clamp {}
// SAFETY: as above.
unsafe impl Sync for Clamp {}

mod pipeline;
pub(crate) use pipeline::*;
include!("indirect/clamps.rs");
include!("indirect/batches.rs");
include!("indirect/record.rs");
mod together;
pub(crate) use together::*;

#[cfg(test)]
mod block_test;
