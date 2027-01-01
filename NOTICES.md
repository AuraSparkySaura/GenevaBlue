# Notices

geneva is free software under the GNU General Public License, version 3 or later (`GPL-3.0-or-later`). The text is in
`LICENSE` (`LICENSE.txt` in the ready package). It comes without any warranty. Copyright belongs to its authors and
contributors, and to those of the projects named below.

geneva is a modified version of VIctory. It was changed from VIctory by the geneva project between November and
December 2026. Whoever passes the program on has to offer its complete source code with it, as the licence says in
section 6.

Nothing of any title is in this package: no program, no data, no picture, no sound and no key. Use geneva only with a
title you own. geneva is not affiliated with or endorsed by the maker of any title, console, graphics card or
operating system. Names of products and companies belong to their owners.

## Where the code comes from

Paths are those of the source folder.

### Projects that code was taken or adapted from

- **VIctory** (<https://github.com/Marvisak/VIctory>), by Marvisak and contributors, `GPL-3.0-or-later`: the base of
  the layer in `larp`.
- **LarpCity** (<https://github.com/larpcity/larp>), by its contributors, `GPL-3.0-or-later`:
  - barrier and queue order changes by vanya890 (#2389, #2378), in `larp-gpu/src/barriers.rs` and
    `larp-gpu/src/host/queue_order.rs`;
  - a resource change by Zum0DePapaya (#3990), in `larp-gpu/src/resource.rs`;
  - guards against lost Intel Arc cards by yxc0915 (#4796) and by gamingwithhomie
    (<https://github.com/gamingwithhomie/larp>).
- **cnf-larp-arc-b580**, by MaxiMaster3557, `GPL-3.0-or-later`: the guards against lost Arc cards (`list_cut`,
  `allocator_per_list`, `command_memory`, `exposure_wait`), partly through LarpCity, and handling of some programs
  on the Arc B580.
- **larp-battlemage**, by BuxtonBolte and contributors, `GPL-3.0-or-later`: the sound code (`larp-formats/src/xma.rs`;
  in `larp-hle/src/modules`: `apu.rs`, `audio.rs`, `audiowork.rs`, `dsp.rs` and the files in `dsp`), the place and the
  numbers of the picture's dark edges (`larp-gpu/src/edges.rs`), and ideas for the Arc B580 named in the source comments.
- **larp-amd**, by its contributors, `GPL-3.0-or-later`: the bound on pages shown at many addresses
  (`larp-gpu/src/watch.rs`) and saved translations kept by the translator's own sources (`larp-shader/src/lib.rs`).
- **larp-more-better** (<https://github.com/larp-more-better/larp-more-better>), by its contributors,
  `GPL-3.0-or-later`: places in the title's programs where rays are walked (`larp-shader/src/emit/sites/walks.rs`), and
  rules for single programs in `larp-shader/src/emit/by_hash/whole.rs`, where the comments name it.
- **VODKA** (<https://github.com/skuza-oss/vodka>), by skuza-oss and contributors, `GPL-3.0-or-later`:
  - the pedestrian and traffic density hooks (`larp-hle/src/population.rs` and `population` in
    `apps/larp/src/hooks.rs`; VODKA names LarpCity #2563 as its source);
  - the model of how XeSS is used (`larp-gpu/src/xess.rs`);
  - audio work on several threads (`larp-hle/src/modules/audiowork.rs`; LarpCity #3858);
  - the rain of wet weathers that carry none (`larp-hle/src/rain.rs`, `rain_fix` in `apps/larp/src/hooks.rs`): VODKA's
    `rain.rs`, kGierek's rebase (#2326, first #1652) of Enlil's rain fix, based on KetcappDev's Larp Universal Rain Fix
    (<https://github.com/KetcappDev/Larp-Universal-Rain-Fix>, `MIT`), its skies and modifiers by CUWF (#4407);
  - the cube array rule for the light profiles of far street lamps (`CUBE_ARRAYS` in
    `larp-shader/src/emit/lower.rs`), after VODKA's rule: credit PandaChanMan #1221, `GPL-3.0`.
- **PengVIn**, by its maintainer and contributors, `GPL-3.0-or-later`: its keyboard and mouse scheme RICO
  (`larp/crates/rico`, with Windows stand-ins for its host). Its key-cap art follows a prompt sheet by PRBC; the
  prompt offsets of the retail build come from PengVIn-AMD.
- **Darner**, by its contributors, `GPL-3.0-or-later`: the cursor on menus and the map and the hooks for it
  (`larp-hle/src/modules/gameinput`), the guard for memory while programs compile (`larp-gpu/src/pipeline/memguard.rs`),
  a memory rule for the title (`larp-hle/src/modules/xmem.rs`), call hooks (`larp-loader/src/callhook.rs`), the drawing
  of mesh pipelines on Intel cards (`larp-gpu/src/mesh_rest.rs`) and a 64-bit image atomic
  (`larp-shader/src/emit/lower.rs`). Some of this came by way of a sister project under the same licence.
- **FFmpeg**, `LGPL-2.1-or-later`, used here under `GPL-3.0-or-later` as that licence allows: the XMA2 frame decoder
  follows `wmaprodec.c` (`larp-formats/src/xma.rs`), and its tables are converted from `wmaprodata.h`
  (`larp-formats/src/xma/tables.rs`).

### Projects that were read as references

- **XCL** (<https://github.com/ivall/xcl>), by ivall and contributors, `GPL-2.0-only`. Fixes inspired by it were
  written anew.
- **AMRIATO**, `GPL-3.0`.

### Shaders

The HLSL programs in `larp/shaders/replace` and `larp/shaders/second` were written by hand for geneva. The public projects
above also carry programs that were made from the title's own and then changed. None of those is here: where geneva needs
such a change, a rule of the translator makes it on the computer of whoever plays, from that person's own copy.

### Methods written anew

No code of these was copied. The comments in the source name them.

- Edge smoothing in the manner of FXAA (Timothy Lottes, NVIDIA, 2009 to 2011): `larp-gpu/src/planes.rs` and
  `larp-gpu/src/smooth.rs`.
- The sharpening of AMD FidelityFX Super Resolution 1.0 (RCAS, Copyright (c) 2021 Advanced Micro Devices, Inc., MIT
  licence): `larp-gpu/src/planes.rs`.
- The reconstructed depth of AMD FidelityFX Super Resolution 2 and 3 (MIT licence): `larp-gpu/src/uncover.rs`.
- Numbers of the console's buffer formats and their channel order, as LLVM and Mesa have them:
  `larp-shader/src/emit/lower.rs`.

## Code of others under the MIT licence

These parts are in the source and in the program.

- **D3D12 Memory Allocator** (`larp-gpu/d3d12ma`, with its own `LICENSE.txt` and `NOTICES.txt`):
  - Copyright (c) 2019-2026 Advanced Micro Devices, Inc. All rights reserved.
- **What D3D12 Memory Allocator names in its notices:** AMD copyrighted code, microsoft-directx-graphics-samples and
  VulkanMemoryAllocator:
  - Copyright (c) 2019 Advanced Micro Devices, Inc. All rights reserved.
  - Copyright (c) Microsoft. All rights reserved.
  - Copyright (c) 2019-2022 Advanced Micro Devices, Inc. All rights reserved.
- **NVIDIA Image Scaling SDK 1.0.3** (`larp-gpu/src/nis`):
  - Copyright(c) 2022 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
- **AMD address library** (addrlib, as shipped in Mesa): the texture layouts in `larp-formats/src/texture.rs` follow
  it:
  - Copyright (C) 2007-2026 Advanced Micro Devices, Inc. All rights reserved.
- **Larp Universal Rain Fix** (<https://github.com/KetcappDev/Larp-Universal-Rain-Fix>): `larp-hle/src/rain.rs` is adapted from VODKA's module, which is
  based on it:
  - Copyright (c) 2026 Larp-Universal-Rain-Fix contributors
- **Mesa, `aco_opcodes.py`** (tag mesa-22.3.0): the opcode names in `larp-shader/src/gfx10/opcodes.rs` are generated
  from it:
  - Copyright (c) 2018 Valve Corporation

The licence of all of them (the words in brackets are only in the form that Valve uses):

~~~~text
Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the Software without restriction, including without limitation the
rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit
persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice (including the next paragraph) shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
~~~~

## Rust

- **Rust standard library**, `MIT OR Apache-2.0`, Copyright: The Rust Project Developers
  (<https://thanks.rust-lang.org>). It is linked into the program. The texts of both licences are among those in
  `LICENSES-THIRD-PARTY.md`. The notices of the parts it is built from are in the file `COPYRIGHT-library.html` of the
  Rust toolchain.
- **Rust crates** linked into the program: their names, versions, licences, addresses and licence texts are in
  `LICENSES-THIRD-PARTY.md`.

## Programs of other companies in the ready package

These are separate files under their makers' own licences. The GNU General Public License of geneva does not cover
them. They are not in the source folder; `scripts/get-runtimes.ps1` fetches them.

- `xess\libxess.dll` (Intel Xe Super Sampling, XeSS), `xess\libxess_fg.dll` (XeSS frame generation) and `xess\libxell.dll`
  (Xe Low Latency), Copyright (C) 2025 Intel Corporation, unchanged from Intel's XeSS SDK 3.0.2
  (<https://github.com/intel/xess/releases/tag/v3.0.2>), under the Intel Simplified Software License. The text is beside them, in
  `xess\LICENSE-XeSS.txt`. The declarations of their functions in `larp-gpu/src/xess.rs` and `larp-gpu/src/xefg/api.rs` were
  written for geneva after Intel's public header files.
- `D3D12\D3D12Core.dll`: Microsoft Direct3D 12 Agility SDK 1.620.2, Copyright Microsoft Corporation, under the
  Microsoft Software License Terms of the package `Microsoft.Direct3D.D3D12`
  (<https://www.nuget.org/packages/Microsoft.Direct3D.D3D12/1.620.2/License>). `d3d12SDKLayers.dll` is not in the
  package.

The program can also use the runtimes of NVIDIA DLSS and AMD FidelityFX where the owner of the computer puts them in
place. They are not in this package.
