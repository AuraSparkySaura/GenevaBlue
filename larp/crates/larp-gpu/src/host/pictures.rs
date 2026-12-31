/// A picture programs write, as the device-removed report names it ([`picture_near`]).
#[derive(Clone, Copy)]
struct WrittenPicture {
    bytes: u64,
    width: u64,
    height: u32,
    format: i32,
    flags: i32,
    /// In a heap (the alias pool's, or one with room behind it); else it has memory of its own.
    placed: bool,
}

/// The title's pictures that programs write, by their address on the card ([`picture_made`]), and
/// the one view slot the addresses are read through. Kept in every build for the device-removed
/// report: a write past the end of a small picture was the page fault of nine runs, and the
/// report, which knew buffers alone, named none. An entry stays after its picture has gone; one
/// made later at the same address replaces it.
static WRITTEN_PICTURES: Mutex<(Option<ID3D12DescriptorHeap>, std::collections::BTreeMap<u64, WrittenPicture>)> =
    Mutex::new((None, std::collections::BTreeMap::new()));

/// The most entries [`WRITTEN_PICTURES`] keeps (new addresses past it are not kept).
const WRITTEN_PICTURES_MOST: usize = 1 << 14;

/// The address on the card a view's 64 bytes at `words` hold, on Intel's cards: `None` where they
/// do not read as a two-dimensional picture of this size.
fn picture_address(words: &[u32; 16], width: u64, height: u32) -> Option<u64> {
    const SURFACE_2D: u32 = 1;
    let size = (u64::from(words[2] & 0x3FFF) + 1, (words[2] >> 16 & 0x3FFF) + 1);
    let at = u64::from(words[8]) | u64::from(words[9]) << 32;
    (words[0] >> 29 == SURFACE_2D && size == (width, height) && at != 0 && at.is_multiple_of(4096)).then_some(at)
}

/// The title's host texture `texture` was made: kept for the report if programs write it, by its
/// address, which is returned. D3D12 tells no texture's address; on Intel's cards it stands in
/// the view the driver writes (measured by itself, driver 9261). Nothing on another card.
pub(crate) fn picture_made(texture: &ID3D12Resource, placed: bool) -> Option<u64> {
    static INTEL: OnceLock<bool> = OnceLock::new();
    // (The typeless formats have no view without one named.)
    const TYPELESS: [i32; 15] = [1, 5, 9, 15, 19, 23, 27, 33, 39, 44, 48, 53, 60, 90, 92];
    let host = host()?;
    // SAFETY: a plain query of a live texture.
    let desc = unsafe { texture.GetDesc() };
    if (desc.Flags & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS).0 == 0
        || desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || TYPELESS.contains(&desc.Format.0)
        || !*INTEL.get_or_init(|| crate::mesh_rest::intel(&host.device))
    {
        return None;
    }
    let mut kept = WRITTEN_PICTURES.lock().unwrap_or_else(|e| e.into_inner());
    if kept.0.is_none() {
        let one = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, NumDescriptors: 1, ..Default::default() };
        // SAFETY: plain creation.
        kept.0 = unsafe { host.device.CreateDescriptorHeap(&one) }.ok();
    }
    // SAFETY: a live texture that programs may write, of a typed format, into the one slot of a
    // heap programs do not see, held under the lock; a slot's first 64 bytes are the CPU's to read.
    let (words, bytes) = unsafe {
        let slot = kept.0.as_ref()?.GetCPUDescriptorHandleForHeapStart();
        host.device.CreateUnorderedAccessView(texture, None::<&ID3D12Resource>, None, slot);
        let words = (slot.ptr as *const [u32; 16]).read_volatile();
        (words, host.device.GetResourceAllocationInfo(0, &[desc]).SizeInBytes)
    };
    let at = picture_address(&words, desc.Width, desc.Height)?;
    if kept.1.len() < WRITTEN_PICTURES_MOST || kept.1.contains_key(&at) {
        let (width, height, format, flags) = (desc.Width, desc.Height, desc.Format.0, desc.Flags.0);
        kept.1.insert(at, WrittenPicture { bytes, width, height, format, flags, placed });
    }
    Some(at)
}

/// For device-removed reports: the picture of [`WRITTEN_PICTURES`] host GPU address `va` lies in,
/// or the nearest one that ends within 4 MiB below it, and the nearest within 4 MiB above.
pub(crate) fn picture_near(va: u64) -> String {
    let kept = WRITTEN_PICTURES.lock().unwrap_or_else(|e| e.into_inner());
    picture_near_in(&kept.1, va)
}

fn picture_near_in(kept: &std::collections::BTreeMap<u64, WrittenPicture>, va: u64) -> String {
    const NEAR: u64 = 4 << 20;
    let name = |at: u64, p: &WrittenPicture| {
        let memory = if p.placed { "in a heap" } else { "memory of its own" };
        format!("{}x{} f{} flags {:#x}, {memory}, at {at:#x}+{:#x}", p.width, p.height, p.format, p.flags, p.bytes)
    };
    // (Pictures share memory in the pool: of those the address lies in, the one that starts last.)
    let mut text = match kept.range(..=va).next_back() {
        Some((&at, p)) if va - at < p.bytes => format!("; inside a picture programs write: {}, offset {:#x}", name(at, p), va - at),
        Some((&at, p)) if va - at < p.bytes + NEAR => {
            format!("; {:#x} bytes past the end of a picture programs write: {}", va - at - p.bytes, name(at, p))
        }
        _ => "; no picture programs write ends near below it".to_owned(),
    };
    if let Some(above) = va.checked_add(1)
        && let Some((&at, p)) = kept.range(above..).next()
        && at - va < NEAR
    {
        text.push_str(&format!("; the next above: {}, {:#x} bytes on", name(at, p), at - va));
    }
    text.push_str(&format!(" ({} such pictures known)", kept.len()));
    text
}

#[cfg(test)]
mod written_pictures_tests {
    use super::*;

    #[test]
    fn a_fault_past_a_picture_names_it() {
        let mask = WrittenPicture { bytes: 0x10000, width: 240, height: 136, format: 62, flags: 5, placed: false };
        let kept = std::collections::BTreeMap::from([(0x5_6D60_0000, mask), (0x5_6D70_0000, WrittenPicture { placed: true, ..mask })]);
        let past = picture_near_in(&kept, 0x5_6D61_E000);
        assert!(past.starts_with("; 0xe000 bytes past the end of a picture programs write: 240x136 f62 flags 0x5, memory of its own"), "{past}");
        assert!(past.contains("the next above: 240x136 f62 flags 0x5, in a heap, at 0x56d700000+0x10000, 0xe2000 bytes on"), "{past}");
        assert!(picture_near_in(&kept, 0x5_6D60_8000).contains("offset 0x8000"));
        let none = picture_near_in(&kept, 0x9_0000_0000);
        assert!(none.starts_with("; no picture programs write ends near below it") && !none.contains("above"), "{none}");
        assert!(!picture_near_in(&kept, u64::MAX).contains("above"));
    }

    #[test]
    fn what_does_not_read_as_the_picture_is_no_address() {
        let mut words = [0u32; 16];
        words[0] = 1 << 29;
        words[2] = 239 | 135 << 16;
        (words[8], words[9]) = (0x6D60_0000, 0xFFFF_8005);
        assert_eq!(picture_address(&words, 240, 136), Some(0xFFFF_8005_6D60_0000));
        assert_eq!(picture_address(&words, 480, 136), None);
        words[8] += 64;
        assert_eq!(picture_address(&words, 240, 136), None);
    }

    /// On this machine's card: two pictures, each found again by its address.
    #[test]
    #[ignore = "requires a local graphics device"]
    fn the_card_s_pictures_are_found_by_address() {
        let host = host().expect("graphics device");
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 240,
            Height: 136,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R16_UINT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let made = [(); 2].map(|()| {
            let mut texture: Option<ID3D12Resource> = None;
            // SAFETY: plain creation.
            unsafe {
                host.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut texture)
            }
            .unwrap();
            texture.unwrap()
        });
        let at = made.each_ref().map(|t| picture_made(t, false).expect("an address: this test is for Intel's cards"));
        assert_ne!(at[0], at[1]);
        for a in at {
            let said = picture_near(a + 0x1000);
            assert!(said.contains(&format!("240x136 f57 flags 0x4, memory of its own, at {a:#x}")) && said.contains("offset 0x1000"), "{said}");
        }
    }
}
