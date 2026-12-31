//! Local barriers and cross-queue waits for a fixed submission order.
//!
//! # Contract
//!
//! Plan a single ordered batch for graphics, compute and copy queues. The caller chooses a queue per job. Each
//! queue accepts submissions in order. Work on a queue may overlap until a barrier. A producer fence covers the
//! submitted prefix. A job with a draw pass ID is a draw. Draws with equal IDs keep their order even across queues.
//! Other jobs have no pass constraint. The caller supplies physical allocation IDs and absolute byte offsets within
//! each allocation so aliases use the same ID.
//!
//! An access describes a nonempty half-open byte interval. Two jobs conflict if they share a byte and at least one
//! writes it. Declare a read-modify-write as a write. Within a job accesses may overlap and never create self
//! dependencies. The caller provides all accesses and remains responsible for API barriers, resource states, queue
//! capabilities and prior batches.
//!
//! Return one row per input job. The barrier field gives the latest local conflict since the preceding full
//! barrier, or none. A full barrier before this job orders the whole previous queue prefix and leaves this job in
//! the new overlapping suffix. Each row lists explicit waits on earlier jobs, newest first. A wait means the
//! producer must complete before this job starts. Jobs on different queues may overlap unless connected by a path
//! of FIFO edges and waits. The planner never adds an unrelated ordering to reduce a count. It never touches the
//! GPU.
//!
//! # Algorithm and minimality
//!
//! For compact allocation and address ranges, divide out common alignment. A range at most 64 units long touches at
//! most two 64-bit masks. A page has reader and writer histories per queue. Walk newest first until a mask
//! intersects, pruning overwritten heads. A chain whose last twelve inserts still leave uncovered bits promotes to
//! a fixed last-access table by bit. No older entry can be needed once the most recent masks cover all bits. This
//! bounds lookup independently of batch length. Sparse keys or longer ranges use the tree below.
//!
//! Compress (allocation, byte) endpoints in lexicographic order. Process ends before starts at a shared boundary.
//! Skip an interval if it opens with none active and its own end is the very next event. Map the remaining
//! intervals to exact elementary spans. A tree records latest reader and writer per queue for whole-node coverage
//! and for any overlap. On a partial query include whole-node history plus intersected children. On a full query
//! use the overlap summary. Increasing job numbers let us overwrite timestamps without propagating lazy updates.
//! Both paths query the whole job before inserting it. A repeated access in the same job can neither hide an
//! earlier writer nor make a self edge. Record the latest draw separately on all three queues for each pass.
//!
//! For each foreign queue retain only the newest conflicting job or preceding same-pass draw. One completion signal
//! covers all preceding work on the producing queue. Starting with the previous local queue completion, examine
//! candidates newest first. Skip a candidate if its completion is already implied. Otherwise wait on it and merge
//! its vector of known queue completions. An older candidate can never imply a newer one. Each retained edge is
//! therefore indispensable for exactly the requested reachability. This reduces foreign waits with implicit prefix
//! completion. A local barrier can still be conservative when a round trip through another queue has already
//! serialized two jobs. GPU runtime also depends on execution costs.
//!
//! For N jobs and A accesses the target is O(N + A log(A+1)) time and O(N+A) space for three queues, with expected
//! constant time pass lookup. One batch owns all state.
//!
//! # Failure and verification
//!
//! Reject zero lengths and overflowing exclusive ends with the first job and access indices. Return no partial
//! schedule. Empty batches and jobs without accesses are valid. Resource and pass IDs are opaque. An empty byte
//! interval is distinct from a job with no accesses.
//!
//! Compare every wait against an independent all-pairs graph with explicit transitive closure on 100,000
//! deterministic randomized batches. Exercise invalid ranges, touching endpoints, aliases, readers, queue
//! inheritance and draw order. Measure 5,000 jobs in an optimized build on this host, excluding input creation and
//! including planning and result allocation. Target under 5 ms. Report input shape and timing variation.
#![forbid(unsafe_code)]

use std::{collections::HashMap, fmt};
mod pages;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Queue {
    Graphics,
    Compute,
    Copy,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Read,
    Write,
}

/// A half-open interval of bytes in one physical allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access {
    pub resource: u64,
    pub offset: u64,
    pub len: u64,
    pub mode: Mode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub queue: Queue,
    /// Draws in the same pass retain their relative order.
    pub draw_pass: Option<u64>,
    pub accesses: Vec<Access>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeError {
    Empty,
    Overflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidAccess {
    pub job: usize,
    pub access: usize,
    pub reason: RangeError,
}
impl fmt::Display for InvalidAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let reason = match self.reason {
            RangeError::Empty => "zero byte length",
            RangeError::Overflow => "exclusive byte end exceeds u64",
        };
        write!(f, "job {}, access {} has {reason}", self.job, self.access)
    }
}
impl std::error::Error for InvalidAccess {}

/// At most one explicit wait per other queue.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Step {
    local: Option<usize>,
    indices: [usize; 2],
    count: usize,
}
impl Step {
    /// Most recent local conflict requiring a full queue barrier before this job.
    pub fn barrier(&self) -> Option<usize> {
        self.local
    }

    /// Zero-based producer job indices in descending order.
    pub fn waits(&self) -> &[usize] {
        &self.indices[..self.count]
    }
}

// Timestamps start at one so an all-zero clock means no prior work.
type Clock = [usize; 3];
fn merge(to: &mut Clock, from: Clock) {
    for (a, b) in to.iter_mut().zip(from) {
        *a = (*a).max(b);
    }
}

#[derive(Clone, Copy, Default)]
struct History {
    writers: Clock,
    readers: Clock,
}
impl History {
    fn record(&mut self, t: Touch) {
        match t.mode {
            Mode::Read => self.readers[t.queue] = t.time,
            Mode::Write => self.writers[t.queue] = t.time,
        }
    }
    fn conflicts(&self, mode: Mode, out: &mut Clock) {
        merge(out, self.writers);
        if mode == Mode::Write {
            merge(out, self.readers);
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Node {
    whole: History,
    any: History,
}

#[derive(Clone, Copy)]
struct Touch {
    lo: usize,
    hi: usize,
    queue: usize,
    time: usize,
    mode: Mode,
}

// A partial visit sees all older intervals covering this node, and only
// the children intersecting the new range. A full visit subsumes both.
fn visit<const PUBLISH: bool>(
    tree: &mut [Node],
    index: usize,
    lo: usize,
    hi: usize,
    t: Touch,
    out: &mut Clock,
) {
    let node = &mut tree[index];
    if t.lo <= lo && hi <= t.hi {
        if PUBLISH {
            node.any.record(t);
            node.whole.record(t);
        } else {
            node.any.conflicts(t.mode, out);
        }
        return;
    }
    if PUBLISH {
        node.any.record(t);
    } else {
        node.whole.conflicts(t.mode, out);
    }
    let mid = lo + (hi - lo) / 2;
    if t.lo < mid {
        visit::<PUBLISH>(tree, index + 1, lo, mid, t, out);
    }
    if t.hi > mid {
        // Preorder layout. A left subtree with n leaves occupies 2*n - 1 nodes.
        visit::<PUBLISH>(tree, index + 2 * (mid - lo), mid, hi, t, out);
    }
}

// Keep endpoint indices in input order. Consecutive ranks on different
// resources form an unused gap that no valid access can cross.
fn compress(jobs: &[Job]) -> Result<(Vec<usize>, usize), InvalidAccess> {
    let count: usize = jobs.iter().map(|j| j.accesses.len()).sum();
    let mut endpoints = Vec::with_capacity(2 * count);
    for (job, j) in jobs.iter().enumerate() {
        for (access, a) in j.accesses.iter().enumerate() {
            let error = |reason| InvalidAccess {
                job,
                access,
                reason,
            };
            if a.len == 0 {
                return Err(error(RangeError::Empty));
            }
            let end = a
                .offset
                .checked_add(a.len)
                .ok_or_else(|| error(RangeError::Overflow))?;
            endpoints.push(((a.resource, a.offset), endpoints.len()));
            endpoints.push(((a.resource, end), endpoints.len()));
        }
    }
    // Ends (odd IDs) precede starts at a shared boundary. At depth
    // zero, a start followed immediately by its own end is isolated.
    // Leave both ranks zero: it cannot conflict with another access.
    endpoints.sort_unstable_by_key(|&(key, id)| (key, id & 1 == 0));
    let mut ranks = vec![0; endpoints.len()];
    let mut previous = None;
    let mut rank = 0;
    let mut active = 0usize;
    let mut events = endpoints.into_iter().peekable();
    while let Some((key, id)) = events.next() {
        if id & 1 == 0 {
            if active == 0 && events.peek().is_some_and(|next| next.1 == id + 1) {
                events.next();
                continue;
            }
            active += 1;
        } else {
            active -= 1;
        }
        if previous.is_some() && previous != Some(key) {
            rank += 1;
        }
        previous = Some(key);
        ranks[id] = rank;
    }
    Ok((ranks, rank))
}

fn tree_requirements(jobs: &[Job]) -> Result<Vec<Clock>, InvalidAccess> {
    let (ranks, span_count) = compress(jobs)?;
    let intervals = ranks.as_chunks::<2>().0;
    let mut at = 0;
    let mut result = vec![[0; 3]; jobs.len()];
    let mut tree = vec![Node::default(); 2 * span_count];
    for (i, job) in jobs.iter().enumerate() {
        let pairs = &intervals[at..at + job.accesses.len()];
        at += pairs.len();
        let touches = job.accesses.iter().zip(pairs).filter_map(|(a, &[lo, hi])| {
            (lo < hi).then_some(Touch {
                lo,
                hi,
                queue: job.queue as usize,
                time: i + 1,
                mode: a.mode,
            })
        });
        for t in touches.clone() {
            visit::<false>(&mut tree, 0, 0, span_count, t, &mut result[i]);
        }
        for t in touches {
            visit::<true>(&mut tree, 0, 0, span_count, t, &mut result[i]);
        }
    }
    Ok(result)
}

/// A local barrier orders all prior work on this queue before this job.
/// Cross-queue waits assume a fence signals completion of the producer prefix.
///
/// # Errors
/// Returns the first invalid byte range in input order.
pub fn schedule(jobs: &[Job]) -> Result<Vec<Step>, InvalidAccess> {
    let needs = match pages::required(jobs) {
        Some(fast) => fast,
        None => tree_requirements(jobs)?,
    };
    let mut separated = [0; 3];
    let mut draws = HashMap::new();
    let mut queues = [Clock::default(); 3];
    let mut completed = Vec::<Clock>::with_capacity(jobs.len());
    let mut steps = Vec::with_capacity(jobs.len());
    for (i, job) in jobs.iter().enumerate() {
        let queue = job.queue as usize;
        let time = i + 1;
        let mut required = needs[i];
        if let Some(pass) = job.draw_pass {
            let prior = draws.entry(pass).or_insert([0; 3]);
            merge(&mut required, *prior);
            prior[queue] = time;
        }
        let mut known = queues[queue];
        let mut step = Step::default();
        if required[queue] > separated[queue] {
            step.local = Some(required[queue] - 1);
            // Only preceding jobs are ordered. This job can overlap the next one.
            separated[queue] = i;
        }
        required[queue] = 0;
        required.sort_unstable();
        for &stamp in required.iter().rev() {
            if stamp == 0 {
                break;
            }
            let producer = stamp - 1;
            if known[jobs[producer].queue as usize] < stamp {
                step.indices[step.count] = producer;
                step.count += 1;
                merge(&mut known, completed[producer]);
            }
        }
        known[queue] = time;
        queues[queue] = known;
        completed.push(known);
        steps.push(step);
    }
    Ok(steps)
}
