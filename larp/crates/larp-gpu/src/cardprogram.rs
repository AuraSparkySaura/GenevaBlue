//! What a program's length, its lane width and the values it holds at once cost on this card, apart
//! from any title.
//!
//! A test of its own device, left out of the normal runs (it measures, it does not check):
//!
//! ```text
//! cargo test --release --offline -p larp-gpu cardprogram -- --ignored --nocapture
//! ```
//!
//! The same number of steps is run by programs that write them all out and by programs that loop over
//! a few: what differs is the code the card must fetch. Then the same steps with more values alive at
//! once, at the widths a program can ask for. Needs the Windows SDK's `dxc.exe` (`LARP_DXC`).

#[cfg(test)]
mod tests {
    use std::fmt::Write;
    use windows::Win32::Graphics::Direct3D::*;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    fn dxc(name: &str, source: &str) -> Vec<u8> {
        let tool = std::env::var_os("LARP_DXC").map(std::path::PathBuf::from).or_else(|| {
            let kits = std::path::Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
            let mut found: Vec<_> =
                std::fs::read_dir(kits).ok()?.flatten().map(|e| e.path().join(r"x64\dxc.exe")).filter(|p| p.exists()).collect();
            found.sort();
            found.pop()
        });
        let dir = std::env::temp_dir().join(format!("larp-cardprogram-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (from, to) = (dir.join(format!("{name}.hlsl")), dir.join(format!("{name}.dxil")));
        std::fs::write(&from, source).unwrap();
        let ran = std::process::Command::new(tool.expect("no dxc.exe"))
            .args(["-nologo", "-T", "cs_6_6", "-E", "main", "-Fo"])
            .arg(&to)
            .arg(&from)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{name}: {}", String::from_utf8_lossy(&ran.stderr));
        let code = std::fs::read(&to).unwrap();
        let _ = std::fs::remove_file(&from);
        let _ = std::fs::remove_file(&to);
        let _ = std::fs::remove_dir(&dir);
        code
    }

    /// A program of `steps` steps for each lane over `alive` values, `body` of them written out and
    /// the rest reached by a loop; `wave`: the lanes it must run in (0: the driver's choice);
    /// programs of different `seed` do the same work in different code.
    fn program(steps: u32, body: u32, alive: u32, wave: u32, seed: u32) -> String {
        let mut s = String::from("RWByteAddressBuffer dst : register(u0);\nByteAddressBuffer src : register(t0);\n");
        if wave != 0 {
            writeln!(s, "[WaveSize({wave})]").unwrap();
        }
        s.push_str("[numthreads(32, 1, 1)] void main(uint3 id : SV_DispatchThreadID) {\n");
        for v in 0..alive {
            writeln!(s, "uint v{v} = id.x * {} + src.Load({});", v * 2 + 1, v * 4).unwrap();
        }
        writeln!(s, "[loop] for (uint r = 0; r < {}; r++) {{", steps / body).unwrap();
        for k in 0..body {
            // (two operations each, never alike, so that none folds into another)
            let (v, w) = (k % alive, (k * 7 + 3) % alive);
            writeln!(s, "v{v} = (v{v} ^ {}u) + (v{w} >> {});", (k + seed * 65_536).wrapping_mul(2_654_435_761) | 1, k % 13 + 1).unwrap();
        }
        s.push_str("}\nuint all = 0;\n");
        for v in 0..alive {
            writeln!(s, "all += v{v};").unwrap();
        }
        s.push_str("if (all == 0xdeadbeef) dst.Store(0, all);\n}\n");
        s
    }

    struct Card {
        device: ID3D12Device,
        queue: ID3D12CommandQueue,
        fence: ID3D12Fence,
        signalled: std::cell::Cell<u64>,
        ticks: f64,
        root: ID3D12RootSignature,
        stamps: ID3D12QueryHeap,
        sink: ID3D12Resource,
        data: ID3D12Resource,
        clock: ID3D12Resource,
    }

    impl Card {
        fn new() -> Card {
            // SAFETY: plain use of a device of our own.
            unsafe {
                let mut device: Option<ID3D12Device> = None;
                D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).unwrap();
                let device = device.unwrap();
                let queue: ID3D12CommandQueue = device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
                    .unwrap();
                let buffer = |kind, bytes: u64, flags, state| {
                    let mut made: Option<ID3D12Resource> = None;
                    let desc = D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                        Width: bytes,
                        Height: 1,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                        Flags: flags,
                        ..Default::default()
                    };
                    let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
                    device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made).unwrap();
                    made.unwrap()
                };
                let view = |kind| D3D12_ROOT_PARAMETER {
                    ParameterType: kind,
                    Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 0, RegisterSpace: 0 } },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                };
                let params = [view(D3D12_ROOT_PARAMETER_TYPE_UAV), view(D3D12_ROOT_PARAMETER_TYPE_SRV)];
                let desc = D3D12_ROOT_SIGNATURE_DESC { NumParameters: 2, pParameters: params.as_ptr(), ..Default::default() };
                let mut blob: Option<ID3DBlob> = None;
                D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None).unwrap();
                let blob = blob.unwrap();
                let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
                let mut stamps: Option<ID3D12QueryHeap> = None;
                device
                    .CreateQueryHeap(
                        &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 },
                        &mut stamps,
                    )
                    .unwrap();
                let (none, uav) = (D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
                Card {
                    fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap(),
                    signalled: std::cell::Cell::new(0),
                    ticks: queue.GetTimestampFrequency().unwrap() as f64,
                    root: device.CreateRootSignature(0, bytes).unwrap(),
                    stamps: stamps.unwrap(),
                    sink: buffer(D3D12_HEAP_TYPE_DEFAULT, 4096, uav, D3D12_RESOURCE_STATE_COMMON),
                    data: buffer(D3D12_HEAP_TYPE_DEFAULT, 4096, none, D3D12_RESOURCE_STATE_COMMON),
                    clock: buffer(D3D12_HEAP_TYPE_READBACK, 16, none, D3D12_RESOURCE_STATE_COPY_DEST),
                    queue,
                    device,
                }
            }
        }

        fn pipeline(&self, name: &str, source: &str) -> ID3D12PipelineState {
            let made = dxc(name, source);
            // SAFETY: the code and the root signature live over the call.
            unsafe {
                self.device
                    .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                        pRootSignature: std::mem::transmute_copy(&self.root),
                        CS: D3D12_SHADER_BYTECODE { pShaderBytecode: made.as_ptr().cast(), BytecodeLength: made.len() },
                        ..Default::default()
                    })
                    .unwrap()
            }
        }

        /// Pipelines of `sources`, made side by side.
        fn pipelines(&self, sources: Vec<(String, String)>) -> Vec<ID3D12PipelineState> {
            std::thread::scope(|s| {
                let parts: Vec<_> = sources
                    .chunks(sources.len().div_ceil(8))
                    .map(|part| s.spawn(move || part.iter().map(|(n, src)| self.pipeline(n, src)).collect::<Vec<_>>()))
                    .collect();
                parts.into_iter().flat_map(|p| p.join().unwrap()).collect()
            })
        }

        /// The best of four runs of `count` dispatches of `groups` groups, `pipelines` in turns, a
        /// barrier behind each with `apart`: ms by the card's clock.
        fn time(&self, pipelines: &[ID3D12PipelineState], count: usize, groups: u32, apart: bool) -> f64 {
            let mut least = f64::MAX;
            for _ in 0..4 {
                // SAFETY: every object lives to the end of the wait.
                unsafe {
                    let allocator: ID3D12CommandAllocator =
                        self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
                    let l: ID3D12GraphicsCommandList =
                        self.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, &pipelines[0]).unwrap();
                    l.SetComputeRootSignature(&self.root);
                    l.SetComputeRootUnorderedAccessView(0, self.sink.GetGPUVirtualAddress());
                    l.SetComputeRootShaderResourceView(1, self.data.GetGPUVirtualAddress());
                    l.EndQuery(&self.stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
                    for n in 0..count {
                        if pipelines.len() > 1 {
                            l.SetPipelineState(&pipelines[n % pipelines.len()]);
                        }
                        l.Dispatch(groups, 1, 1);
                        if apart {
                            l.ResourceBarrier(&[D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() }]);
                        }
                    }
                    l.EndQuery(&self.stamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                    l.ResolveQueryData(&self.stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &self.clock, 0);
                    l.Close().unwrap();
                    self.queue.ExecuteCommandLists(&[Some(windows::core::Interface::cast(&l).unwrap())]);
                    let next = self.signalled.get() + 1;
                    self.signalled.set(next);
                    self.queue.Signal(&self.fence, next).unwrap();
                    let began = std::time::Instant::now();
                    while self.fence.GetCompletedValue() < next {
                        assert!(began.elapsed().as_secs() < 20, "the card did not finish");
                        std::hint::spin_loop();
                    }
                    self.device.GetDeviceRemovedReason().unwrap();
                    let mut at = std::ptr::null_mut();
                    self.clock.Map(0, None, Some(&mut at)).unwrap();
                    let t = at.cast::<[u64; 2]>().read();
                    self.clock.Unmap(0, None);
                    least = least.min(t[1].wrapping_sub(t[0]) as f64 * 1000.0 / self.ticks);
                }
            }
            least
        }
    }

    // SAFETY: the test only makes pipelines from several threads, which D3D12 allows.
    unsafe impl Sync for Card {}

    /// Many small dispatches of different programs in turns, as a title's frame has them: the same
    /// steps written out against the same steps in a loop.
    #[test]
    #[ignore = "measures the card; run it by name"]
    fn crowd() {
        let card = Card::new();
        println!("{:>6} {:>8} {:>7} {:>10} {:>14} {:>14}", "steps", "written", "groups", "programs", "together us", "one by one us");
        for steps in [512u32, 2048, 8192] {
            for body in [64, steps] {
                let sources = (0..32).map(|n| (format!("c{steps}_{body}_{n}"), program(steps, body, 16, 0, n))).collect();
                let made = card.pipelines(sources);
                for groups in [1, 32] {
                    for programs in [1, 32] {
                        let us = |apart| card.time(&made[..programs], 320, groups, apart) * 1000.0 / 320.0;
                        println!("{steps:>6} {body:>8} {groups:>7} {programs:>10} {:>14.2} {:>14.2}", us(false), us(true));
                    }
                }
            }
        }
    }

    /// The same steps with more values alive at once, at the widths a program can ask for.
    #[test]
    #[ignore = "measures the card; run it by name"]
    fn widths() {
        let card = Card::new();
        println!("{:>6} {:>6} {:>12}", "alive", "lanes", "2048 gr. ms");
        for alive in [16u32, 32, 64, 128, 256] {
            for wave in [0, 16, 32] {
                let made = card.pipeline(&format!("w{alive}_{wave}"), &program(4096, 512, alive, wave, 0));
                println!("{alive:>6} {wave:>6} {:>12.3}", card.time(&[made], 1, 2048, false));
            }
        }
    }

    /// One program, its steps written out more and more: alone, and with work for the whole card.
    #[test]
    #[ignore = "measures the card; run it by name"]
    fn lengths() {
        const STEPS: u32 = 24_576;
        let card = Card::new();
        println!("{:>8} {:>12} {:>12}", "written", "2 groups ms", "2048 gr. ms");
        for body in [256, 1024, 4096, 8192, STEPS] {
            let made = [card.pipeline(&format!("l{body}"), &program(STEPS, body, 8, 0, 0))];
            println!("{body:>8} {:>12.3} {:>12.3}", card.time(&made, 1, 2, false), card.time(&made, 1, 2048, false));
        }
    }
}
