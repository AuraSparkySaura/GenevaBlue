/// An allocator and a closed list of their own (the card copies' lists,
/// [`Host::own_pair`]).
type Prelude = (ID3D12CommandAllocator, ID3D12GraphicsCommandList);

/// The places in [`HostList::leases`].
const LEASE_LIST: usize = 0;
const LEASE_PRELUDE: usize = 1;
const LEASE_BEHIND: usize = 2;
/// (geneva, `clamp_ahead`)
const LEASE_AHEAD: usize = 3;

/// Timestamps per list (diagnostics); commands past them are not timed.
#[cfg(feature = "diagnostics")]
pub(crate) const STAMPS: u32 = 4096;

/// A marker's text and the host range its command reads.
type Note = (String, Option<(u64, u64)>);


/// The notes of the host list whose raw pointer is `list` ([`NOTE_BOOKS`]).
fn note_book(list: usize) -> Option<std::sync::Arc<Mutex<Vec<Note>>>> {
    let books = RUNTIME.note_books.lock().unwrap_or_else(|e| e.into_inner());
    books.iter().rev().find(|(at, _)| *at == list).and_then(|(_, book)| book.upgrade())
}

/// What a title list submitted holds beside its host list
/// (`crate::list`'s `taking`).
#[derive(Clone, Copy, Default)]
pub(crate) struct Repeat {
    /// The title recorded a wait for earlier work (pipeline sync 0x420)
    /// into it: the title's setup lists, run before a list that reuses a
    /// transient page another queue, or this one earlier in the frame,
    /// released. Its submission goes behind everything submitted before it
    /// on both host queues.
    pub(crate) syncs: bool,
    /// It is submitted again with no reset since its last submission: its
    /// host list is one given back, which is not run, and the wait is
    /// recorded anew.
    pub(crate) again: bool,
    /// And its first submission did work besides its syncs, which is not
    /// run again.
    pub(crate) worked: bool,
}

/// What a list does with a title texture ([`HostList::named`]).
struct Named {
    /// Held until the list is reset.
    _copy: std::sync::Arc<crate::resource::HostTexture>,
    /// The list's last use of it ([`HostList::uses`]): the legacy state
    /// of a use that writes it, [`TEXTURE_READ`] for any that reads it, 0
    /// with none yet; and the states of the uses since that last changed,
    /// together.
    last: u32,
    seen: u32,
    /// A command of the list writes it, or a barrier of the title's in the
    /// list takes it to a layout the title writes it in.
    write: bool,
}

impl Named {
    fn of(copy: &std::sync::Arc<crate::resource::HostTexture>) -> Named {
        Named { _copy: copy.clone(), last: 0, seen: 0, write: false }
    }
}

/// The host states in which a texture is written (target, unordered
/// access, depth write, stream out, copy and resolve destination, video
/// writes, ray-tracing structure): a list whose uses of a texture have
/// none of them only reads it.
const WRITE_STATES: u32 = 0x4 | 0x8 | 0x10 | 0x100 | 0x400 | 0x1000 | 0x2_0000 | 0x8_0000 | 0x40_0000 | 0x80_0000;

/// The pass that draws the twin of a depth plane into the plane: one
/// triangle over each mip of each slice, its pixel shader writing the
/// twin's texel as the depth, with the depth test "always" and no stencil
/// (the stencil plane is copied through a buffer and not touched here).
///
/// A 16-bit twin holds whole steps of 1/65535, and the depth written is
/// the step times the float nearest 1/65535 (0x37800080). That is how
/// The title's tiled lighting computes the depth of the
/// rectangles it then draws with the test "equal", one class of materials
/// a draw (all six of its vertex shaders multiply the class number by that
/// constant), so the pass and the draw give the host the same float, and
/// the host turns the same float into the same 24 bits. The step divided
/// by 65535 is another float for 512 of the 65,536 steps (none under 257),
/// and lands in another 24-bit step for 127 of them (none under 385).
pub(crate) const PLANE_CORNERS: &str = r#"
float4 corner(uint i : SV_VertexID) : SV_Position {
    return float4(float(i & 1) * 4.0 - 1.0, float(i >> 1) * 4.0 - 1.0, 0.0, 1.0);
}
"#;
pub(crate) const PLANE_STEPS: &str = r#"
Texture2DArray<uint> twin : register(t0);
float plane(float4 p : SV_Position) : SV_Depth {
    return float(twin.Load(int4(int2(p.xy), 0, 0))) * asfloat(0x37800080);
}
"#;
pub(crate) const PLANE_FLOATS: &str = r#"
Texture2DArray<float> twin : register(t0);
float plane(float4 p : SV_Position) : SV_Depth {
    return twin.Load(int4(int2(p.xy), 0, 0));
}
"#;

/// Views of twins the pass reads, in a heap of ours used as a ring.
/// shortcut: a view must last until its list has run; with a pass for
/// each command that writes a twin of a depth plane (a handful a frame)
/// the ring is far from coming round.
const PLANE_VIEWS: u32 = 256;

