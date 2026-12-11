# Developer's probes and reverse-engineering tools

The released mod holds none of this. The probes are built only with the `dev-probes` feature of
both crates (`ucb-gta6` for GTA, `ucb-uncrashed` for the bridge), to re-establish the games'
addresses and structures after an update; what they teach goes to `docs/re-notes.md` (GTA VI:
§ 8, Uncrashed: the rest).

## Developer's version of the mod

```powershell
& .\tools\install.ps1 -Dev   # developer's version (probes)
& .\tools\install.ps1        # released version, to go back
```

The probes then wait for a `ucb-gta6-probe.txt` file next to the mod
(`%LOCALAPPDATA%\CNF-Larp\mods\`): its presence turns on the first two below, its lines the
others. Their findings go to the mod's log (`%LOCALAPPDATA%\CNF-Larp\logs\ucb-gta6-*.log`),
under the targets named. Checks: `cargo test --workspace --features
ucb-gta6/dev-probes,ucb-uncrashed/dev-probes` and the same `cargo clippy` (both builds are
checked).

| Probe | Enabled by | What it does | Log target |
|---|---|---|---|
| Collision probe (`game/bounds_probe.rs`) | the file | When the drone is hit, every collision bound near it: kind, type byte, boxes, first bytes of its primitives. | `probe` |
| Focus and copies search (`game/focus_probe.rs`, `game/ped_probe.rs`) | the file | On foot, the image's globals and the copies of the character's position that follow them; in flight, which of them stay at the takeoff. | `focus` |
| Readers' trace (`game/read_trace.rs`) | line `trace-readers` | Once per session, 10 s on foot: hardware data breakpoints on every thread for 5 s on the character's position and its copies; every instruction touching them, with its thread. The game slows down meanwhile. | `trace` |
| Settings diff (`game/settings_diff.rs`) | line `settings-diff` | Once on foot, for 6 minutes: the bytes of the image's writable data that only take two values, each held 0.7 s or more (a player's toggle). Every flip and its change times (ms) in `logs\ucb-gta6-settings-diff.txt`, rewritten every 30 s. | `settings` |

Settings diff protocol: one action every 10 s or so (an option set then put back, a mode
entered then left), noted in order; menus pause the game, so their changes stand out. Then
`python -I tools/re/group_flips.py DUMP` gives the times when many bytes changed (the
actions), and `python -I tools/re/group_flips.py DUMP T1,T2,...` the bytes changing exactly at
those times.

## Developer's version of the bridge

Built by the same `-Dev`. Each tool waits for its file next to the bridge
(`%LOCALAPPDATA%\CNF-Larp\mods\ucb\`, or `target\release\` with `ucb-bench`) and writes there.

| Tool | Enabled by | What it does |
|---|---|---|
| Explorer (`explore.rs`) | `ucb-explore.txt` | Dumps what Uncrashed declares (data tables, enums, classes, live objects) through runtime reflection, once at the main menu and once in flight, to `ucb-explore-<when>.txt`. Its lines pick extra dumps (`search`, `drones`, ...). |
| Video signal search (`explore.rs`) | line `video` | What Uncrashed declares and holds about its video signal (analog or digital): enums, properties, functions, live objects and materials named after it, cameras, settings objects; at the main menu and 5 s into the flight, to `ucb-explore-video-menu.txt` and `ucb-explore-video.txt`. |
| Collision probe (`explore_collisions.rs`) | line `collisions` | In flight: the cost of building collisions of 2 000 to 100 000 triangles, and how they hold. |
| OSD capture probe (`capture_probe.rs`) | line `capture` | Whether Uncrashed's own OSD can be taken as an image: two half-size BMPs and statistics. |
| Lens measurement (`lens_test.rs`) | `ucb-lens-test.txt` | Uncrashed's lens shown in phases for `ucb-bench --capture` (see `docs/testing/lens.md`). |
| Range probe (`range_probe.rs`) | `ucb-range-probe.txt` | In flight, after 8 s: the drone placed 100 m up at 0 to 2 000 m along X, 4 s each, then at 2, 10 and 30 km with the map's `MaxDistance` raised; every 0.5 s its position, the map's out-of-map ratio and distance to its box, the signal loss and `MaxDistance` in the log. Everything put back (re-notes § 16). |
| Video signal captures (`signal_test.rs`) | `ucb-signal-test.txt` | In flight, after 12 s with the same drone and Uncrashed not paused (drone placed and settled, on the ground): Uncrashed draws its world again for about 40 s (8 s first for its auto exposure) and shows the camera's view without any effect, every frame of 8 s of analog without the lens, without any effect again, a few frames of analog with the lens, every frame of 3 s of digital without the lens, then without any effect. Frames as `ucb-capture-signal-<phase>-<n>.bmp`, sequences as `ucb-seq-<phase>-NNNN.bmp` with their times (`ucb-seq-<phase>.csv`), and the camera's effects with their values (`ucb-signal-test-values.txt`), for fitting the mod's own analog and digital effects. About 3 to 4 GB on disk. Everything restored at the end. |

## Ghidra

The game image is the largest file of `%LOCALAPPDATA%\CNF-Larp\cache\images\`. Needs Ghidra
(`GHIDRA_INSTALL_DIR`) and a JDK (`JAVA_HOME`, or `java` on the path).

```powershell
& .\tools\re\ghidra-analyze.ps1   # once per game build: hours, about 16 GB (do not play meanwhile)
& .\tools\re\ghidra-query.ps1 <Script>.java <args...>   # read-only, about a minute
```

The project goes to `%LOCALAPPDATA%\ucb-re\ghidra`. Scripts (`tools\re\`), addresses in hex at
the preferred base `0x140000000`, one per line in the input file:

| Script | Arguments | Output |
|---|---|---|
| `DecompileAt.java` | input, output, max lines | For each address (an instruction's next one, as the readers' trace gives): the instruction before it, its function, callers, C. |
| `RefsNear.java` | input, output, before, after, max size | References to `[address - before, address + after)` grouped by function with the offset (`W` for writes); the functions up to max size decompiled. |
| `Callers.java` | input (function entries), output, max size | Each function's call sites; the callers up to max size decompiled. |
| `VtableAround.java` | input (vtable slots), output, radius, max size | The table holding each slot (start, length, index) and the entries within the radius; those of the first table decompiled. Its code range is this build's `.text`. |
