# GenevaBlue

**geneva** runs one Xbox Series title on Windows, on a laptop whose graphics are part of the processor: an Intel Arc 140T that shares 32 GB of memory with everything else.

The title's own processor code runs as it is. geneva stands in for the console's system, translates the console's shaders to Direct3D 12 and turns its draws into ours. It is a modified version of [VIctory](https://github.com/Marvisak/VIctory) with parts from other free projects ([credits](#credits-and-licence)). Most of the work here went into one question: what does it take to make this playable on a card this small, and why. All of it is on this page, so that owners of other weak PCs can do the same.

**No part of any title is here, and nothing here helps to get one.** You need your own copy. geneva only reads that folder.

| | |
|---|---|
| Made and measured on | Core Ultra 7 255H, Arc 140T, 32 GB shared, driver 32.0.101.9261, Windows 11 |
| Picture | 960x544 drawn, enlarged to the window by Intel XeSS. No ray tracing |
| Speed with frame generation 2x, as it starts (2.3 hours in the world, 1.0.1) | in the middle 15 pictures drawn and 31 shown a second; slowest 1%: 12 drawn, 24 shown |
| Speed without it (5 h 46 min, one build earlier) | in the middle 19 a second; slowest 1%: 14 |
| This version | passed its tests, not played yet. 1.0.4 was played for 1 hour 39 minutes and 1.0.3 for 4 hours 7 minutes here, each in one go and without a crash, drawn at 1280x720: in the middle 13 pictures drawn and 26 shown a second |
| Other PCs | on one it stood still for good at the first scene of the world, with every version so far; the developer mode this one asks for and its safe mode are meant for that ([known faults](#known-faults)). Other cards: see [Another weak PC](#another-weak-pc) |
| Aim, not reached | 30 drawn pictures a second with the look as it is, the slowest 1% at 20 or more |

To play: [what you need](#what-you-need), [get started](#get-started), [if something goes wrong](#if-something-goes-wrong), [keys](#keys), [known faults](#known-faults). To learn from it: [what was done, and why](#what-was-done-and-why), [what is right only on this laptop](#what-is-right-only-on-this-laptop), [another weak PC](#another-weak-pc).

## What you need

- Your own copy of the title, unpacked, version 1.0.2.1 (`game_scarlett_master.exe`).
- Windows 11 and an Intel Arc 140T (Core Ultra 200H) with driver 32.0.101.9261. Other cards may work if they have mesh shaders, shader model 6.6 and enhanced barriers. As far as we know that is Nvidia from GTX 16 and RTX on, AMD from RX 6000 and Radeon 600M on, and Intel Arc; a GTX 10, an RX 5000 or older cannot. Nobody has tried, and a few lines have to be changed first: [Another weak PC](#another-weak-pc).
- 32 GB of memory, 18 GB of it free at the start (22 are better: close the browser). With less `play.cmd` stops and says so; see [Another weak PC](#another-weak-pc).
- An SSD with about 20 GB free for geneva, the charger plugged in, Windows' best performance mode.
- [Microsoft Visual C++ Redistributable (x64)](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist), 14.40 or newer.
- Windows' developer mode switched on: press Windows key + R, type `ms-settings:developers`, and switch Developer Mode on. geneva asks about it at the first start. With it the graphics driver builds every shader in full before the title uses it. Without it Windows refuses that: the driver hands out quick versions first and builds the full ones while you play. geneva has only been played with it on. While it is on, apps from outside the Store are easier to install; you can switch it off again any time.

## Get started

1. Download `geneva-<version>-win64.zip` from [Releases](../../releases/latest) and unpack it into a plain folder such as `C:\geneva` (not OneDrive, not Program Files).
2. Another card than the Arc 140T, or less than 32 GB of memory? Then change the lines named under [Another weak PC](#another-weak-pc) in `settings.ini` now, before the first start.
3. Double click `play.cmd`. The first time it asks for `game_scarlett_master.exe`; after that it remembers. Then a window with the settings opens: Play starts the title.
4. Wait. The first start makes the shaders for your card ([below](#the-first-start-and-the-shaders)). While it loads, the top of the picture counts the shaders, and the title bar of the window says "Loading, not stuck".
5. Play a few minutes, close the title and start again. Judge the speed from the second start on.

The program is not signed, so Windows may show a blue window before it runs it: choose More info, then Run anyway. The file `SHA256SUMS.txt` beside the zip lets you check the download, and you can [build it yourself](#build-it-yourself).

When the title closes, `play.cmd` packs a report (`report-<date>.zip`): the log, the settings and what computer you have, without your Windows user name, pictures or any part of the title. Nothing is sent anywhere. To tell us about a problem open an issue, say what you saw and where, and attach that file.

## If something goes wrong

| What you see | What to do |
|---|---|
| It says that too little memory is free | Close the browser. `play.cmd anyway` starts all the same |
| The window stays black and says that it sets up Intel's frame generation | Let it work: about 30 seconds here with the charger in and 100 on battery, longer on some computers, and only once for each graphics driver. After 3 minutes the title starts without it, and the next start asks whether to try again. To do without it for good set Frame generation to Off in the settings window |
| It closes while it makes shaders | Start it again: it goes on where it was. If memory ran out, set `pipeline_workers = 2` |
| A launcher says that a DLL or the Visual C++ runtime is missing (0xC0000135), and it is installed | Look at the last line of its details. If it names `game_scarlett_master.exe`, the launcher starts the title itself in place of geneva: set the executable to `app\geneva.exe` ([With a launcher](#with-a-launcher)) |
| "device removed" or 0x887A0006: Windows took the card away | Is Windows' developer mode on ([What you need](#what-you-need))? Then one change at a time: put `#` before `checks_off` in `lists\live.txt`, then `list_cut = 128`, then `compute_queue = 0` |
| The launcher's window goes down to the taskbar when the title appears | geneva does that: a launcher that stays open behind the title goes on drawing, and here that cost 5 to 9 ms a picture. `minimise_launcher = 0` leaves it where it is |
| The picture lags or tears in fast turns | That is frame generation. F4 switches it off |
| The picture stands still for good | Wait half a minute. If the graphics chip has stopped, geneva says so and asks whether to close it. If Windows' developer mode is off, switch it on first: the next start asks about it. If it was on, the next start goes into safe mode: the chip then gets all its work in a single row, so that no part of it waits for another (slower; the last row of the settings window). If no window comes, end geneva in the Task Manager. Look whether your graphics driver is as new as the one named at the top. If Intel's frame generation had only just begun, the settings window says so at the next start: choose Off there. Please send us the report and the small file `stalls.log` from the folder `data` (with ViceLauncher `app\data`): it says who waited for whom |
| You want to begin from nothing | Delete the folder `cache`. Your saves are in the folder `data` |
| You want it gone | Delete geneva's folder (your saves are in it, in `data`). Only Intel's driver keeps a cache file of its own, as for every program |

A window with the settings most people change opens before every start: resolution, anti-aliasing, sharpness of the picture and of the textures, shadows, frame generation, frame rate limit, view distance, textures, window or fullscreen and a few more, each with what it costs. What you change is kept beside your saves and stays when geneva is updated. If you switched the window off, hold Shift while geneva starts, or run `play.cmd settings`.

Everything else is in `settings.ini`, each group with its reason. A key may stand there once: change its line, do not add a second one.

`play.cmd` also takes a word, typed in a Command Prompt in geneva's folder: `check` (everything but the start), `look` (only looks over the saved pipelines), `timing` (with the card's timers in the log, 5 to 13 ms a picture slower), `report` (packs the logs that are not packed yet).

## With a launcher

`geneva.exe` also starts by itself, without the script and without arguments, so a launcher that takes a runner of your own can start it:

- as a repository: this one; the newest release holds one zip with one program in it, `geneva.exe`
- as a folder or a zip: the unpacked package, program `geneva.exe`

It looks for the title in the folder the launcher names (`VICTORY_GAME_DIR`), then in `game-path.txt` and in the folders `game` and `..\game`; if it is nowhere, a window asks once. `VICTORY_DATA_DIR` and `VICTORY_CACHE_DIR` move the saves and the cache.

**ViceLauncher works** (tried with 3.1.2). On its Ports page press + (Add a runner) and fill in:

| Field | What to type |
|---|---|
| Name | `GenevaBlue` |
| Repository | `AuraSparkySaura/GenevaBlue` |
| Executable | `app\geneva.exe`, exactly like that. It is the program Windows starts, and it opens the title for you. Not `game_scarlett_master.exe`: that is the title itself, made for the console, and Windows cannot start it |

Then press Install, and Play. The launcher wants to know where the title is as well: that goes into its settings, as the folder with `game_scarlett_master.exe` in it.

The other launchers are not tried yet. A launcher that empties the program's folder at an update also empties the cache and the saves in it, unless it gives folders of its own. If one does not work, use `play.cmd` and tell us.

## The first start, and the shaders

The title holds 25,889 shader programs for the console's graphics. None of them is in this package, neither as it was nor changed. What is in it, and what your computer makes:

| | Where it comes from |
|---|---|
| 12 programs written by hand for geneva (faces, ocean, light probes, reflections, depth) | in the package, ready |
| The translation of the title's programs | made on your computer from your own copy, at the first start |
| Quicker forms of 351 heavy programs | the same. The package holds the list of which ones and how (`lists/forms.txt`), not the programs |
| Changes to single programs (light in rooms, the phone's screen, thin wires, hair, rays) | the same, as rules of the translator |
| What to make ahead | lists from many hours of play, so that you do not have to find out by stutter |

The first start compiles some 10,200 pipelines, six at a time: about 9 minutes on this laptop until you stand in the world, and longer on a slower processor. Half of it happens at the title's first screen, half while the world loads, and the top of the picture counts along, in a window its title bar too: it is not stuck. If it closes on the way, start it again: it goes on where it was.

Before the second start opens the title it makes the quicker forms of the models' pipelines, some 10,500 more, which takes about 2 minutes here. Later starts look over what is saved in 11 seconds and go on. (Timed on 31 December: the first start in the title from an empty cache, the second one without it.) A new graphics driver throws all of it away, so its first start is long again.

## What was done, and why

A card like this one is slow in other places than a large one. It has little memory bandwidth, shares its memory with the processor, and pays much for every stop between two pieces of work. Most gains came from there, not from drawing less.

All numbers are milliseconds a drawn picture on this laptop, measured on and off within one run where nothing else is said. They were measured one at a time, most on pictures of 55 to 80 ms, some on earlier versions: do not add them up.

### Memory

The title expects a console's 10 GB for itself. Here Windows, the title and the card share 32 GB, and early versions ran out.

| What | Why | What it gave |
|---|---|---|
| Free memory is put into whole pieces before the start (`whole_blocks`, `card_cushion_mb`) | The card reads memory up to 18 times slower where Windows hands it out in single pages of 4 KB, and in a Windows used for hours nearly all of it comes that way | about 4 to 6 ms in a used Windows, nothing in a fresh one (whole runs compared). No restart of Windows is needed before playing |
| The title's archives are read past Windows' file cache (`direct_reads`) | The cache grew to 6 or 7 GB that nobody could take back | that memory |
| What loading touched once is given back (`give_back_mb`) | It stayed in memory for the rest of the run | once seen: 14.7 GB in use down to 2.0, in one second |
| Shaders are compiled when they are first drawn with, except those that long runs used (`draws_on_demand`, `compute_on_demand`), and translated code is let go (`code_let_go`) | The title creates some 80,000 pipelines and draws with a few thousand | 1.2 GB at a start (measured without the title), and most of the compiling |
| One version of a program is compiled in place of two (`forms_alone`) | A quicker form used to be kept beside the first one | about 28% less to compile at a first start (reckoned from the times of one) |
| A compile waits while memory is short (`compile_guard`); two shadow programs for hair, of which one takes over 13 and up to 18 GB to compile, are never made | Such compiles ended runs | |
| Small texture heaps (32 and 16 MB), kept textures bounded to 640 MB | Large heaps stayed half empty, and the store of kept textures grew to 1.5 GB | room for frame generation |
| Command lists give back what one heavy picture made them take (`trimlists`) | Memory grew by 24 MB a minute | no growth in 5 h 46 min |

Least memory free in that run: 5.0 GB; with frame generation 5.2 GB.

### Rendering

| What | Why | What it gave |
|---|---|---|
| Drawn at 960x544 and enlarged by XeSS, edges and sharpness done in one last pass at the window's size | A pixel costs about 40 ns here | 21 ms go into this size (reckoned); 832x464 would save 5.6 more, 720x400 9.4 (F7) |
| Textures of surfaces are taken finer than 960x544 needs (`finer_textures`), and smoothed over more points where they are seen at a low angle (`surface_filter`) | The title asks for the finer ones in a field of its samplers that this program did not read up to 1.0.2: roads, walls, clothes and faces were up to two levels too soft. XeSS makes detail of them, as Intel advises | a clearer picture; the price is not measured yet |
| Finer textures are loaded farther out (`stream_finer`) | The title loads them for the small size it draws at, so the line above could show only a part of them beyond the first metres | not measured yet |
| Half of the far world is drawn however busy the card is (`far_least`) | It followed what the card had left, and most of the time that was nothing: far houses, trees and grass stood at their thinnest, and came and went | not measured yet; the whole far world against the thinnest one is 2 to 7.5 ms by day |
| Some of the title's own options are a step up (`picture.` lines) | Finer shadows of the sun, hills that throw theirs farther, sharper people and cars: they cost next to nothing at this size | not measured yet; the finer shadows of the sun alone made no difference |
| The title's many command lists are played into one (`one_list`) | The end of a list costs 20 to 65 microseconds, and there were about 300 a picture | 7.4, later 2.6 more |
| Barriers name what they wait for (`arc_named_waits`) | The general kind makes this driver empty the card's cache, about 100 times a picture | 2.05 |
| Checks of neighbouring lists are done together (`join`) | Each check was a stop of its own | 4.8, later 9.2 |
| Heavy compute programs run 16 threads wide in place of 32 (`forms_list`) | The console runs 64 wide. At 32 the long programs run out of registers on this card; at 16 each thread has twice as many | 2.8, 4.0 and 6.0 in three trials, each with other groups and another version |
| Needless guards left out (`sound_list`) | The console says 0 times anything is 0, and the translation paid for that at every product. Where every input is a number it is not needed | part of the row above |
| The title's models are drawn by two programs of our own (`arc_native_models`, `arc_plain_mesh`) | The card empties its mesh stage at every change of program, and the title changes it for nearly every draw | 3.3 |
| The lamps' shadow pictures are copied slice by slice (`slice_copies`) | They were copied there and back at every wait | the copies took 4 to 6 in slow pictures at night (not timed on against off) |
| Far things stay as long as they are large enough to see, and fade (`far_view`, `far_whole`) | Fixed distances made houses and trees pop | the far world follows what the card has left |
| Slowly changing light is renewed in two pictures of six (`pair_shaders`) | It costs the same every time and hardly changes | 1.2 (one trial while walking, so weak) |
| No ray tracing, and a little light for rooms in its place (`rt = off`, `room_light`) | One traced ray costs far more than the card has; without any, rooms were black | F2 and F3 change it |
| What shines mirrors the last picture's light, not the open sky (`gleam`) | Every ray that leaves the screen brought back the sky: the back of a car shone blue over a dark road | 0.5 ms in a test on its own; not measured in play yet |
| Frame generation by Intel's XeSS (`frame_generation = 2x`) | The rest of the way to a smooth picture | 21.5 drawn became 17.6 drawn and 35 shown. It costs 10.3 ms and 0.6 GB, and the answer to your hands is that of the drawn pictures. F4 |
| Intel's frame generation sets itself up beside the title | At its first start it makes programs of its own. That was inside the title's first picture: 18 seconds here, more than 30 on another PC, and after 30 the title takes itself for hung and ends. It made more of them at the first scene of the world, where the picture stood for 9.5 seconds here and for 36 on battery: those are made in the set up now too | a first start that gets through, and the title loads meanwhile |
| Places that were hidden a picture ago are named to the upscaler (`larp-gpu/src/uncover.rs`) | It takes the past of each place from the picture before, and there the past is that of whatever stood in front: a faint red copy of the tail lights lay on the road behind the driven car. The depth of the last picture and the way the camera went now find those places | in recorded pictures at 98 km/h, 82% of the road just behind the car is named in place of 36%, and the red copy is gone. 0.5 ms at 960x544, 0.1 of them new |
| Intel's upscaler and Intel's frame generation take turns where they make their shaders | Both at once end the program inside Intel's driver. Since 1.0.1 they met for a moment at every start, and one start here ended so | a test that brings them together on purpose ended in 5 of 5 starts as on a new PC and in 2 of 12 later ones; with turns in none of 121 set-ups |
| Fullscreen is a window without a frame over the whole screen (`borderless = 1`), and the picture keeps its shape | Real exclusive fullscreen switches Intel's frame generation off. Windows hands such a window to the screen directly all the same, and nothing behind it is drawn. Where the screen is not 16:9 there are black bars, which cost nothing | as quick as in the window (0.4 ms less in a test program) |
| The screen enlarges the finished picture itself (`present_lines = 1080`, "Fullscreen, faster") | A picture as large as this screen has 2.4 times the pixels of 1080p, and every made-up one has them again | 3.6 ms less a picture and 0.3 GB less memory (test program). Letters get a little softer |
| The crash recorder notes only our own labels (`dred_labels_only`) | Microsoft's recorder at full detail is part of every picture | 82.6 to 70.6 (two runs compared) |


### Porting

| What | Why |
|---|---|
| The console's shader code is decoded and written anew as DXIL (`larp/crates/larp-shader`) | Its programs are compiled for the console's card. There is no source |
| Rules for programs whose 64 threads work as one (`emit/by_hash.rs`) | This card runs 8, 16 or 32 at a time, many other PC cards 32. A program that asks "has any of us 64 ..." gives half results if it is only cut in two. Either one PC thread carries two of the console's, or two groups exchange their answers |
| Programs that write to targets with a gap between them get their outputs numbered anew (`emit/by_hash/code.rs`) | The console counts its outputs without the gap. Skin with make-up and tattoos lost one of them |
| Wet weathers of free play get the rain and the sky of the title's own drizzle, rain or storm (`rain_fix`) | Several wet kinds carry no rain in the title's data, and the map of the clouds that is asked for it stays empty here: it thundered without a drop. Missions, scenes and weathers a script picks stay as they are |
| Rays are taken out by the translator (`emit/sites/no_rays.rs`) | The title's own code has an answer for "nothing was hit". One rule makes 64 programs take it |
| Indirect work is checked before the card reads it (`indirect`, `clamp_*`) | The title asks for work whose size the card finds out by itself. An oversized request loses the card |
| Long command lists are cut (`list_cut`), command memory is kept (`command_memory`) | Without either this card hung or was lost within seconds or hours. All 22 losses with an address were at the first use of new command memory |
| The title's own system calls, sound, saves, storage and input (`larp/crates/larp-hle`) | The console's system is not there. Sound decoding and mixing came from a sister project |
| A thread that waits really sleeps (`fencewait.rs`) | The title waits with an instruction this processor lacks; the stand-in took two thirds of a fast core |
| Keyboard and mouse beside the pad (RICO, [the keys](#keys)) | The console build knows only a pad |

### Pace

Thirty uneven pictures look worse than twenty even ones. The title's ticks start at an even beat (`steady_beat`), which follows the card between 20 and 30 a second (`steady_beat_free`), and without frame generation pictures are shown at even steps of the 120 Hz screen (`show_even`): seconds with a visible jolt fell from 36% and 20% to 8%. As it starts, with frame generation, Intel's library shows the pictures and `show_even` rests; the jolts were not counted there. To play without frame generation take both lines, `frame_generator` and `frame_generation`, out of `settings.ini`: F4 alone does not bring `show_even` back.

### Tried, and not worth your time

| What | What it gave |
|---|---|
| Leaving out what stands behind houses and hills | nothing: 50.32 against 50.34 ms. Two draws in three light no pixel, but such a draw costs only about 0.5 microseconds |
| More of the work on a second queue | the same job runs 1.5 to 2 times slower there: the card has one set of units |
| 16 threads wide for every compute program | only 95 of 412 got smaller, and several got slower. Time each one |
| Less code for its own sake | 9 to 12% fewer instructions, and several programs slower |
| Holding the processor back to leave power for the card | no effect |
| AMD's frame generation | 8 drawn pictures a second in the middle, ghosting. Intel's was kept |
| Command lists without a cut | 16 ms saved, and the card was lost within minutes |
| No checks of indirect work at all | 2 to 8 ms saved, and the card was lost twice |

## What is right only on this laptop

These were chosen by measuring this one computer. They may be useless or wrong on yours.

| What | Why |
|---|---|
| The list of quicker shaders (`forms_list`, `sound_list`) and the ones written by hand (`arc_twins`) | Each was kept because it was quicker on the Arc 140T. The 16 wide ones need a card that runs 16 wide: Intel's do, most others do not. The program sees that by itself and uses the plain translation |
| `arc_named_waits`, `one_list`, `arc_plain_mesh`, `arc_native_models`, `mesh_rest` | They go round what is slow on this card: barriers, list ends, changes of mesh programs |
| `list_cut`, `command_memory`, `allocator_per_list`, `intel_depth16_as_32` | Against hangs and faults of this card with driver 9261 |
| `card_budget`, `card_cushion_mb`, `whole_blocks`, `kept_textures`, `free_memory_wanted` | Sized for 32 GB shared between processor and graphics |
| `cores = wide` | For 16 processors of three kinds |
| `screen_hz = 120` | The laptop's screen |
| Windows' developer mode is on here | Without it the driver builds every shader twice, a quick version first ([What you need](#what-you-need)). Before it was switched on, on 10 December, this laptop lost the card about once in 2,000 pictures; the first run with it lasted 5,800. Much else has changed since, so how much of that it was is not known |
| Windows waits 10 seconds for the card here (`TdrDelay = 10`, `TdrDdiDelay = 20` in the registry), not 2 as on other PCs | Set long ago, while the card still hung in tests. Whether 2 seconds are enough has not been tried yet. If yours loses the card while it loads, tell us: `computer.txt` in the report says what is set |
| Two particle programs left out (`lists/asleep.txt`) | This driver's compiler never finished them |

The lists of what the title draws with (`used-draws`, `used-compute`, `drawn`, `quads`, `models`) describe the title, not the card. They should hold everywhere.

## Another weak PC

Nobody has run this version on another card, so this is a way to go, not a promise.

What should carry over to any weak PC (from the code and from what was measured here, not tried): a small inner picture enlarged by XeSS, no rays, far things kept by their size on the screen, only used shaders compiled ahead, memory given back after loading, archives read past Windows' file cache, an even beat. On a chip that shares the PC's memory, a handheld's too, the whole pieces of memory as well: there other chips may gain less or nothing. What probably does not is the table above.

In short:

1. **Start with the settings as they are,** but for these changes, made before the first start:
   - any card but the Arc 140T: take the two lines `frame_generator` and `frame_generation` out of `settings.ini`
   - a card that is not Intel's: also take out `forms_list`, `sound_list` and `arc_twins`, add the line `indirect_clamp = 1`, and put `#` before `checks_off` in `lists\live.txt`. The last two keep checks on that guard against a lost card
   - 16 GB of memory: also the line of the table below
   - two graphics chips: geneva takes the first one Windows lists. On a desktop plug the screen into the stronger card. On a laptop choose it in Windows' settings (System, Display, Graphics) for `geneva.exe` and for two copies of it beside it, named `geneva-first.exe` and `geneva-build.exe`: `play.cmd` starts under these names too
2. **Find out which side is slow.** The log (`play.log` in the newest folder under `reports`) says how long the card stood without work, in the lines that begin with `queue times per real frame: nothing queued`. If that is a good part of each picture, the processor is the limit, and fewer pixels will not help.
3. **If it is the card:** a smaller inner picture first (F7), then shorter distances (`far_drop`), then quicker shader forms timed on your own card: put `#` before the lines of one group in `lists\forms.txt`, compare, and keep what is quicker.
4. **If it is memory:** `texture_detail = 1 level down`, a smaller `card_budget`, `pipeline_workers = 2`. The settings here do not fit 16 GB; whether any do is open. `play.cmd` stops with less than 18 GB free: type `play.cmd anyway` in a Command Prompt in geneva's folder, or lower `free_memory_wanted`.
5. **Change one thing at a time** and compare inside one run, not between two.
6. **Tell us what you find,** good or bad, in an issue: your card and driver, the settings you changed, and the report.

| Your PC has | Change | How sure |
|---|---|---|
| Another Intel Arc | keep the settings, time the groups of `lists\forms.txt` | reasoned |
| A card with memory of its own | `whole_blocks = 0`, `card_cushion_mb = 0`; on an Arc also take out `card_budget` | reasoned |
| An AMD or Nvidia chip | `indirect_clamp = 1`; take out `intel_depth16_as_32`. `upscaler = fsr` or `dlss` needs the maker's file and its place in `fsr_path` or `dlss_path` | not tried |
| 16 GB in all, shared with the card | `texture_detail = 1 level down`, `stream_budget = 2500`, `card_budget = 5000`, `card_cushion_mb = 2048`, `kept_textures = 256`, `pipeline_workers = 2`, no frame generation, `play.cmd anyway` | not tried as a set |
| Too few pictures, the card is the limit | `upscaler_scale = 0.4333` (832x464), then `0.375` (720x400: thin wires break) | measured here: 5.6 and 9.4 ms |
| Slow in wide views | a shorter `far_drop`, for example `1:750,2:400,12:100,13:40,4:350` | reckoned: 0.7 ms, and things pop in |
| A processor with one kind of core | `cores = title` against `cores = wide`, one run each | not tried |

Leave about 4 GB of memory free: at 1 to 2 GB free pictures took 65 ms and more in place of 55 here, and near zero the card was lost once (`memory.csv` in `reports` shows it).

## Known faults

- 30 drawn pictures a second are not reached. Heavy roads by the sea and forests seen from high up are the slowest places.
- Not looked at in play yet: the drops and puddles of the rain that wet weathers bring now (`rain_fix`), and what shines (`gleam`).
- Not seen at work yet: the light of rooms follows the title's camera (halls without windows could burn out white by day), and the phone's screen should be readable by day (in the evening it is).
- A dark ragged edge under and round cars.
- A murky screen under water.
- White speckle on sunlit roofs, a grid of bright dots in blurred backgrounds of close-ups, a washed-out mini-map, soft faces in crowds, black mirrors.
- Shade is flatter than on the console, as no rays are traced.
- Short freezes when many textures come in at once.
- The laptop froze once after 2.5 hours; the cause is not known. It did not come back in three later runs of up to 5 h 46 min.
- On one other PC geneva stood still for good at the first scene of the world, in every version so far and with frame generation off as well. Its graphics chip got the work for that scene and did not finish it. The cause is not proven. This version asks for Windows' developer mode, which is on here and may not have been there. It also has a safe mode, which takes out the places where one part of the chip's work waits for another, goes into it by itself after such a stop, and writes down what the chip waited for.

## Keys

An Xbox pad works too, and the prompts follow whichever you used last. [All keys](larp/crates/rico/KEYBINDS.txt) (`KEYS.txt` in the package). The ones you need first:

| Key | |
|---|---|
| W A S D, mouse | move, steer, look; left and right click fire and aim |
| Shift, Space, Ctrl | run; jump and handbrake; crouch |
| E, R, F | get in and use; take and reload; hit |
| Tab | weapon wheel (hold), holster (tap) |
| M, B, P | map, phone, pause |
| Alt | your partner: hold, or tap to keep the panel open |
| In a plane | W nose up, S nose down, A and D roll, Shift and Ctrl more and less throttle |
| In a helicopter | W climbs, S goes down, Ctrl nose down (forward), Shift nose up, Z and C turn |

geneva's own:

| Key | |
|---|---|
| Alt + Enter | a window or the whole screen |
| F2, F3 | less, more light in rooms |
| F4 | frame generation: 2x, 3x, 4x, off |
| F5 | the darkened rim of the picture |
| F6 | lets the mouse go, or takes it again |
| F7 | size of the inner picture: 960x544, 832x464, 720x400. In an aircraft: the other set of flying keys |
| F11 | a panel with the numbers of this moment |
| F12 | the title's settings |

They last until you close the title. The lasting ones are in the settings window and in [settings.ini](config/arc-140t.ini).

## Build it yourself

You need Windows 11, [Rust](https://rustup.rs) (the version in `larp/rust-toolchain.toml` comes by itself), Visual Studio Build Tools with "Desktop development with C++", and the Windows SDK.

```
powershell -ExecutionPolicy Bypass -File scripts\get-runtimes.ps1
powershell -ExecutionPolicy Bypass -File scripts\build.ps1 -Zip
```

The first fetches Microsoft's Direct3D runtime and Intel's XeSS from their makers and checks them against known sums; both are not in this repository. The second builds the program and puts the package together in `dist`. `scripts\check.ps1` runs the tests.

| Folder | What is in it |
|---|---|
| `larp/apps/larp` | the program, its settings and its start |
| `larp/crates/larp-gpu` | Direct3D 12: lists, barriers, memory, pipelines, frame generation |
| `larp/crates/larp-shader` | the translator from the console's shader code |
| `larp/crates/larp-hle` | the console's system: files, sound, input, saves |
| `larp/crates/larp-loader`, `larp-formats`, `larp-core`, `rico` | loading, file formats, settings, keyboard and mouse |
| `larp/shaders` | the programs written by hand |
| `config`, `lists` | the settings and the lists of the Arc 140T |
| `scripts` | start, build, tests |

## Credits and licence

geneva is free software under the [GNU General Public License, version 3 or later](LICENSE), without any warranty. It is a modified version of **VIctory** by Marvisak and contributors, with parts from **LarpCity**, **cnf-larp-arc-b580**, **larp-battlemage**, **larp-more-better**, **VODKA**, **PengVIn** (keyboard and mouse) and **Darner**, with the rain of **Larp Universal Rain Fix** by way of VODKA, and with **FFmpeg**'s sound decoder as the model for ours. [NOTICES.md](NOTICES.md) says which part came from whom. Without them there would be nothing here to make quicker.

XeSS is Intel's and the Direct3D 12 runtime Microsoft's, each under its own licence; they are only in the ready package.

geneva is not affiliated with or endorsed by the maker of any title, console, graphics card or operating system.
