//! The translations a run on this card uses, taken out of its shader cache by program hash, for
//! work on a program outside the layer. Nothing of a run: the one function is an ignored test.

#[cfg(test)]
mod tests {
    /// `LARP_EXPORT` = `<list of hashes>;<shader cache folder>;<created-shaders.bin>;<file to write to>`:
    /// what each program may write (`crate::draw` `stored_by`), a line each.
    #[test]
    #[ignore = "reads a run's shader cache"]
    fn writes() {
        use larp_shader::{ResourceType, RootType};
        let spec = std::env::var("LARP_EXPORT").expect("LARP_EXPORT");
        let part: Vec<&str> = spec.split(';').collect();
        let &[list, cache, programs, out] = part.as_slice() else { panic!("four parts") };
        crate::host::host().expect("a card");
        crate::shader_cache::use_shader_cache(cache.into());
        let programs = crate::pipeline::created_containers(&std::fs::read(programs).unwrap());
        let mut text = String::new();
        for hash in std::fs::read_to_string(list).unwrap().split_whitespace() {
            let Some(container) = programs.get(hash) else { continue };
            let anew = crate::shader_cache::counts().1;
            let Ok(t) = crate::pipeline::translated_of(container) else {
                text += &format!("{hash} does not translate\n");
                continue;
            };
            let anew = if crate::shader_cache::counts().1 > anew { " (not in the cache)" } else { "" };
            let strides = t.host.root_srvs.contains(&larp_shader::emit::SLOT_STRIDES);
            let (heap, shifts) = (t.heap, t.host.root_srvs.contains(&larp_shader::emit::SLOT_SHIFTS));
            let faults = t.host.root_uavs.contains(&larp_shader::emit::SLOT_FAULTS);
            assert!(!faults || t.host.root_srvs.contains(&larp_shader::emit::SLOT_MEMORY), "{hash}: notes faults of memory it does not reach");
            let (anywhere, picked) = (t.writes_memory(), t.writes_picked());
            text += &format!("{hash} stage={} stores={} address={} strides={strides} heap={heap} shifts={shifts} replaced={} views={} anywhere={anywhere} picks={picked} images={} root={} table={}{anew}\n",
                if t.threads.is_some() { "cs" } else { "gfx" }, t.stores, t.stores_by_address, t.replaced, t.stores_views, t.stores_images, t.host.root_uavs.len(),
                t.used.iter().filter(|u| u.kind == ResourceType::Uav && u.root == RootType::Table).count());
        }
        std::fs::write(out, text).unwrap();
    }

    /// `LARP_EXPORT` = `<list of hashes>;<created-shaders.bin>;<file to write to>`: the uses of buffers by which each program
    /// may reach one that its list of named views does not tell (`crate::draw` `stored_by`, `heap_buffers`), a line each:
    /// through an entry of a table at a place the code computes, through a fixed entry not named, and from the whole heap,
    /// by one load or picked between several. An empty list: every program there is.
    #[test]
    #[ignore = "reads the title's programs"]
    fn picks() {
        use larp_shader::resource::{Role, Source, track};
        use larp_shader::{Container, FourCC, RootType};
        let spec = std::env::var("LARP_EXPORT").expect("LARP_EXPORT");
        let part: Vec<&str> = spec.split(';').collect();
        let &[list, programs, out] = part.as_slice() else { panic!("three parts") };
        let programs = crate::pipeline::created_containers(&std::fs::read(programs).unwrap());
        let list = std::fs::read_to_string(list).unwrap();
        let mut hashes: Vec<&str> = list.split(|c: char| !c.is_ascii_hexdigit()).filter(|w| w.len() == 16).collect();
        if hashes.is_empty() {
            hashes = programs.keys().map(String::as_str).collect();
        }
        hashes.sort_unstable();
        hashes.dedup();
        let known = std::sync::atomic::AtomicUsize::new(0);
        let told = |container: &[u8]| -> Result<Vec<String>, String> {
            let c = Container::parse(container).map_err(|e| e.to_string())?;
            let dxil = c.part(FourCC::DXIL).ok_or("no code")?;
            let mut said = Vec::new();
            for native in larp_shader::native_programs(dxil.data).map_err(|e| e.to_string())? {
                let p = larp_shader::spill::build(&native).map_err(|e| e.to_string())?;
                let st = larp_shader::structure::structure(&p);
                let res = track(&p, &native.layout, native.stage, st.as_ref().ok()).map_err(|e| e.to_string())?;
                for d in res.descriptors.iter().filter(|d| d.role == Role::Resource) {
                    let name = p.blocks[d.site.0].insts[d.site.1].name();
                    if !["buffer_", "tbuffer_", "s_buffer_"].iter().any(|n| name.starts_with(n)) {
                        continue;
                    }
                    let what = if name.contains("store") || name.contains("atomic") { "stores" } else { "reads" };
                    let plain = matches!(d.source, Source::Loaded { .. });
                    for leaf in d.source.leaves() {
                        let (Source::Loaded { load, first } | Source::Fetched { load, first }) = leaf else { continue };
                        let Some((_, a)) = res.scalar.iter().find(|s| s.0 == *load) else { continue };
                        let Some(root) = native.layout.get(a.param) else { continue };
                        let fixed = matches!(leaf, Source::Loaded { .. }) && a.dynamic.is_none() && !res.waterfall.loads.contains(load);
                        let entry = (a.offset / 4 + u32::from(*first)) / 8;
                        let named = || native.used.iter().any(|u| u.root == RootType::Table && u.slot == root.slot && u.table_offset_dwords / 8 == entry);
                        let how = match root.root {
                            RootType::Table if !fixed => "a table's entry it computes",
                            RootType::Table if !named() => "a table's entry not named",
                            RootType::ResourceHeap if plain => "the heap, one load",
                            RootType::ResourceHeap => "the heap, picked between several",
                            RootType::Table => {
                                known.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                continue;
                            }
                            _ => continue,
                        };
                        let kind = if name.starts_with("s_buffer_") { "constants" } else { "a buffer" };
                        said.push(format!("{:?} {what} {kind} of {how}", native.stage));
                    }
                }
            }
            said.sort();
            said.dedup();
            Ok(said)
        };
        let next = std::sync::atomic::AtomicUsize::new(0);
        let lines = std::sync::Mutex::new(Vec::new());
        std::thread::scope(|s| {
            for _ in 0..10 {
                s.spawn(|| {
                    while let Some(hash) = hashes.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                        let line = match programs.get(*hash).map(|c| told(c)) {
                            None => vec!["not among the title's programs".to_string()],
                            Some(Err(e)) => vec![format!("not taken apart: {e}")],
                            Some(Ok(said)) => said,
                        };
                        lines.lock().unwrap().extend(line.into_iter().map(|l| format!("{hash} {l}")));
                    }
                });
            }
        });
        let mut lines = lines.into_inner().unwrap();
        lines.sort();
        lines.push(format!("{} programs looked at, {} uses through a table's entry they name", hashes.len(), known.into_inner()));
        std::fs::write(out, lines.join("\n")).unwrap();
    }

    /// `LARP_EXPORT` = `<list of hashes>;<created-shaders.bin>;<file to write to>`: whether each mesh program of the
    /// list has the parts its stand-in is made of (`crate::plain`), and why not. Translates anew, no cache. A fourth
    /// part, a folder: the parts go there as `<hash>.<part>.dxil`.
    #[test]
    #[ignore = "reads the title's programs"]
    fn mesh_parts() {
        use larp_shader::emit::{MeshPart, translate_mesh_part};
        let spec = std::env::var("LARP_EXPORT").expect("LARP_EXPORT");
        let part: Vec<&str> = spec.split(';').collect();
        let (&[list, programs, out], folder) = match part.as_slice() {
            [three @ .., folder] if three.len() == 3 => (<&[&str; 3]>::try_from(three).unwrap(), Some(std::path::Path::new(*folder))),
            three => (<&[&str; 3]>::try_from(three).expect("three parts, or four"), None),
        };
        let programs = crate::pipeline::created_containers(&std::fs::read(programs).unwrap());
        let list = std::fs::read_to_string(list).unwrap();
        let hashes: Vec<&str> = list.split_whitespace().collect();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let said = std::sync::Mutex::new(Vec::new());
        std::thread::scope(|s| {
            for _ in 0..6 {
                s.spawn(|| {
                    while let Some(hash) = hashes.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                        let line = match programs.get(*hash) {
                            None => format!("{hash} not among the title's programs"),
                            Some(c) => {
                                // (the translation by its hash: what a change of the translator changes)
                                let parts = [("vertices", MeshPart::Vertices), ("triangles", MeshPart::Triangles)].map(|(name, part)| {
                                    match translate_mesh_part(c, part) {
                                        Ok(host) => {
                                            if let Some(folder) = folder {
                                                std::fs::write(folder.join(format!("{hash}.{name}.dxil")), &host.dxil).unwrap();
                                            }
                                            format!("{name} {}", &blake3::hash(&host.dxil).to_hex()[..16])
                                        }
                                        Err(e) => format!("no {name}: {e}"),
                                    }
                                });
                                format!("{hash} {}", parts.join("; "))
                            }
                        };
                        said.lock().unwrap().push(line);
                    }
                });
            }
        });
        let mut said = said.into_inner().unwrap();
        said.sort();
        std::fs::write(out, said.join("\n")).unwrap();
    }

    /// `LARP_EXPORT` = `<list of hashes>;<shader cache folder>;<created-shaders.bin>;<folder to write to>`.
    /// A fifth part, a folder of `<hash>.order` files (`crate::reordered`): each must be one the layer takes.
    /// Stops at the first program the cache does not hold in this build's form: what is written is
    /// what the game runs, byte for byte.
    #[test]
    #[ignore = "reads a run's shader cache"]
    fn export() {
        let spec = std::env::var("LARP_EXPORT").expect("LARP_EXPORT");
        let part: Vec<&str> = spec.split(';').collect();
        let (&[list, cache, programs, out], orders) = part.split_first_chunk().expect("four parts");
        crate::host::host().expect("a card");
        crate::shader_cache::use_shader_cache(cache.into());
        let programs = crate::pipeline::created_containers(&std::fs::read(programs).unwrap());
        std::fs::create_dir_all(out).unwrap();
        let (mut written, mut taken) = (0, 0);
        for hash in std::fs::read_to_string(list).unwrap().split_whitespace() {
            let Some(container) = programs.get(hash) else {
                println!("{hash} is not among the title's programs");
                continue;
            };
            let shader = crate::shader_cache::host_shader(container).unwrap();
            let (_, missed) = crate::shader_cache::counts();
            assert_eq!(missed, 0, "{hash} was not in the cache: another build's or another card's cache");
            std::fs::write(format!("{out}/{hash}.dxil"), &shader.dxil).unwrap();
            written += 1;
            if let Some(order) = orders.first().and_then(|dir| std::fs::read(format!("{dir}/{hash}.order")).ok()) {
                let code = crate::reordered::made_of(&order, &shader.dxil).unwrap_or_else(|why| panic!("{hash}: {why}"));
                assert_ne!(code, shader.dxil);
                taken += 1;
            }
        }
        println!("{written} programs written, all from the cache; {taken} have another order the layer takes");
    }
}
