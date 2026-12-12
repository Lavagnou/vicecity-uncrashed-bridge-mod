# Vice City Uncrashed Bridge Mod

Fly the **Uncrashed** FPV drone in **GTA VI**. The real Uncrashed runs in the background and
flies the drone with its own physics, drones, controls, rates and settings. The mod puts that
drone in Vice City: you see through its camera, with Uncrashed's own OSD, and it crashes into
GTA's buildings, trees and ground.

![The mod menu, opened with F11](docs/images/menu-flight.png)

> [!IMPORTANT]
> - **You need your own copy of [Uncrashed](https://store.steampowered.com/app/1682970/) on Steam.**
>   The mod contains nothing from Uncrashed: no code, no pictures, no files. It drives the game
>   you own while it runs next to GTA.
> - This is an unofficial fan project. It is not affiliated with the developer of Uncrashed or
>   with Rockstar Games.

> [!WARNING]
> **This is a vibe-coded project: it was written entirely by Claude Opus 5.5 (Anthropic's AI).**
> The code, the research on both games, the docs and this README all come from the AI, guided by
> a hobbyist who is not a developer. Nobody has reviewed the code line by line.
>
> It is full of bugs, not optimised, and lightly tested. **Back up your GTA save files before you
> try it.** Running two games at once needs a powerful PC. Updates will be irregular, so feel
> free to fork it and make it better.
>
> **Updates of Uncrashed or larp will probably break the mod.** It relies on the inner workings
> of both games, which can change with any update, and there is no guarantee that it will work
> with any version other than the ones it was made with (Uncrashed Steam build 26145167,
> LarpCity 1.3.0 and the CNF build of larp of December 2026). If the mod stops working after an
> update, wait for a fixed version of the mod, or roll back the game if you can.

## Contents

- [How it works](#how-it-works)
- [What you need](#what-you-need)
- [Installation](#installation)
- [Using the mod](#using-the-mod)
- [The menu](#the-menu)
- [Known issues](#known-issues)
- [Troubleshooting](#troubleshooting)
- [Uninstalling](#uninstalling)
- [For developers](#for-developers)
- [License](#license)

## How it works

When you start FPV mode, the mod launches Uncrashed through Steam, in a small window in the
background. Both games then run side by side:

- **Uncrashed** simulates the drone: physics, motors, battery, propeller damage, your controller
  and your rates. It also draws its own OSD, which the mod shows over GTA's image.
- **GTA VI** draws the world. The mod moves GTA's camera onto the drone every frame and applies
  an FPV lens, like Uncrashed's, and an analog video look if you fly analog.
- **The city's shapes** around the drone (buildings, ground, props) are read from GTA and sent
  to Uncrashed, so the drone collides with them. GTA loads the city around the drone, not
  around your character, so you can fly anywhere on the map: there is no range limit.
- **Your character** stays standing where you took off, visible: fly around them. Nothing the
  drone flies over reaches them (no drowning over water, no mission marker, no cutscene). If
  they are pushed or fall, they are put back. If GTA moves them itself (a respawn, a loaded
  save), the flight ends.
- **GTA's HUD** (minimap, weapon, prompts) is hidden while you fly, behind Uncrashed's OSD, and
  comes back when you land.
- **GTA's autosaves** are turned off while you fly and back on as soon as you land: quitting the
  game during a flight leaves your save as it was before the takeoff.
- **While FPV mode starts**, the screen shows an analog receiver's static, "searching for video
  signal", and what it waits for (Uncrashed starting, the drone placed, the video coming).

Your Uncrashed settings and files are never changed: the mod blocks any write by Uncrashed to
its saves, bindings and settings, and does not start Uncrashed's flight if it cannot. Everything
the mod changes in Uncrashed or GTA is changed in memory only, for the session.

## What you need

- Windows 10 or 11, 64-bit.
- **GTA VI for PC**, started with the **larp** launcher: **LarpCity** (made with 1.3.0) or the
  CNF build of larp (CNF-Larp).
- **Uncrashed**, installed and owned on Steam. Steam must be running.
- A radio transmitter in USB joystick mode, or a gamepad. The mod uses the controls you set up
  in Uncrashed.
- A good PC: GTA VI and Uncrashed run at the same time.

## Installation

1. Download the latest `vicecity-uncrashed-bridge-mod-<version>.zip` from the
   [**Releases page**](../../releases/latest).
2. Open your larp folder: the one that holds `bin\larp.exe`. Press <kbd>Win</kbd> + <kbd>R</kbd>,
   type its path, then press <kbd>Enter</kbd>:
   - **LarpCity**: `%LOCALAPPDATA%\CNF-Larp-Community`
   - **CNF build**: `%LOCALAPPDATA%\CNF-Larp`
3. Copy the zip's files into it, and merge them with the folders already there:
   - **LarpCity**: copy the **`mods`** folder only. LarpCity loads mods by itself, so don't copy
     `bin\winmm.dll`. You should end up with:

     ```
     CNF-Larp-Community\
     └── mods\
         ├── ucb_gta6.dll          the mod itself
         └── ucb\ucb_uncrashed.dll the bridge, loaded into Uncrashed
     ```

   - **CNF build**: copy the **`bin`** and **`mods`** folders. If `bin\winmm.dll` already
     exists there, make a copy of it somewhere safe first: it belongs to another mod loader, and
     the mod's own loader replaces it. You should end up with:

     ```
     CNF-Larp\
     ├── bin\winmm.dll             the mod loader (loads every DLL in mods\)
     └── mods\
         ├── ucb_gta6.dll          the mod itself
         └── ucb\ucb_uncrashed.dll the bridge, loaded into Uncrashed
     ```

4. **Close Uncrashed** if it is running. The mod launches it itself when you need it.

That's it. Start GTA VI with larp as usual.

## Using the mod

1. Start Steam, then GTA VI with larp, and load your game.
2. Press **F11** to open the mod menu.
3. Click **Start FPV mode**. The first launch of Uncrashed takes a little while (the status in the
   menu's top-right corner says so). The drone then appears 2 m in front of your character, and
   its camera replaces GTA's.
4. Fly with your radio or gamepad, as in Uncrashed: arm, take off, crash, reset.
5. To stop, press F11 and click **Stop FPV mode**. You are back on foot where you took off.

**Tips:**

- **Prepare Uncrashed** launches Uncrashed in the background without taking off, so that the
  next takeoff is instant. **Close Uncrashed** closes it to get its memory back once you are done
  flying; it starts again at your next flight.
- Uncrashed stays open in the background between flights (paused and silent). In the
  **Settings** tab, you can have it closed after a number of minutes without FPV mode, or
  launched as soon as your game is loaded. Both are off by default.
- In the **Controls** tab, you can assign a key, a gamepad button or a radio switch to start and
  stop FPV mode without opening the menu. With a switch, its position is the mode.
- **Reset**: a first press resets the drone after a crash. A second press within 3 seconds
  brings it back to its takeoff point.
- The menu works with the mouse, or with a gamepad: D-pad to move, A to choose, B to close,
  LB/RB to change tabs. Only F11 opens it.
- When a new version of the mod is out, an orange **Update available** badge shows at the top of
  the menu (see [Updates](#updates)).

## The menu

The mod keeps its own settings. The first time, it imports them from Uncrashed; after that, what
you change in the menu stays in the mod and is never written back to Uncrashed.

### Flight

Start or stop FPV mode, launch Uncrashed in advance or close it, and see its status.

### Drone

Pick the drone you fly: Uncrashed's official drones, or the builds you saved in Uncrashed. Their
pictures come from your own Uncrashed, so they appear once it has started.

![Drone tab](docs/images/menu-drone.png)

### Rates

Your rates, imported from Uncrashed: their type (Betaflight, Actual, Raceflight, Kiss,
Quickrate) and that type's values for each axis (for Actual: center sensitivity, max rate and
expo), then throttle mid, hover point and throttle expo. Drag a value, or
double-click it to type one. **Re-import from Uncrashed** takes them from Uncrashed again.

![Rates tab](docs/images/menu-rates.png)

### Controls

The control that starts and stops FPV mode, and the device that flies the drone. That device's
mapping (sticks, arm, turtle flip, reset, respawn point) is taken from Uncrashed the first time,
and you can change it here, with a stick calibration. Gamepads and radios plugged into your PC
are listed by their name (the mod reads them itself, in the background, without taking them away
from GTA or Uncrashed).

![Controls tab](docs/images/menu-controls.png)

### Settings

The FPV view (field of view, lens distortion, camera angle, digital or analog video), the
flight settings (propeller damage, infinite battery, drone volume) and the size of the menu's
text and of the mod's messages (the menu window keeps its size).
Next to each value, the one set in Uncrashed, for reference.

**Uncrashed in the background:** close Uncrashed after a number of minutes without FPV mode,
and launch it with GTA so that your first flight is instant. Both are off by default. Launching
it with GTA keeps Uncrashed running for your whole game session, even when you don't fly: only
turn it on if your PC runs both games at once with ease.

![Settings tab](docs/images/menu-settings.png)

### Updates

What's new in each version of the mod. Once per game session, the mod asks GitHub for the list
of its releases (nothing else is sent: no name, no identifier). When a newer version is out, a
badge says so at the top of the menu, and this tab shows its notes with a button that opens the
[Releases page](../../releases) in your browser. The mod never downloads or installs anything
itself: you update it by hand, as you installed it. **Later** hides the badge until the next
version. Without internet, the notes of your version still show.

![Updates tab](docs/images/menu-updates.png)

## Known issues

- **The first takeoff takes time**, while Uncrashed starts. Use **Prepare Uncrashed** to start it
  in advance.
- **A new version of Uncrashed or larp can break the mod** at any time (see the warning at the
  top). Check the [Releases page](../../releases) for a fixed version.
- **Performance** depends a lot on your PC, since both games run at once.
- While you fly, your character stands where you left them: people and traffic around them go on
  as usual.

## Troubleshooting

- **F11 does nothing:** check that the files are in the right folders (see
  [Installation](#installation)), and that larp loaded the mods (LarpCity's `logs\play.log`
  says `mod loaded`).
- **"Uncrashed not launched" or "Steam did not launch Uncrashed":** start Steam, check that you
  own Uncrashed and that it is installed, and close it if it was already running.
- **"Uncrashed: incompatible":** this version of Uncrashed is not one the mod knows (see the
  warning at the top), or the mod could not protect your Uncrashed files and so does not fly it.
  The message in the menu says which.
- **My gamepad or radio is not listed in the Controls tab:** plug it in before opening the
  menu, and check that Windows sees it (<kbd>Win</kbd> + <kbd>R</kbd>, `joy.cpl`). A radio must
  be in USB joystick mode.
- **Something else:** the mod's logs are in the `logs` folder of your larp folder
  (`ucb-gta6-*.log` for the mod, `ucb-loader.log` for the CNF loader), and the bridge's logs in
  `mods\ucb\`. Attach them when you report a problem.

The mod's own settings are in `%APPDATA%\ucb-gta6\settings.toml`. Delete this file to start again
from Uncrashed's settings.

## Uninstalling

Delete `mods\ucb_gta6.dll` and the `mods\ucb` folder from your larp folder. On the CNF build,
delete `bin\winmm.dll` too, and if you had another `winmm.dll` before, put your copy back.

## For developers

The mod is written in Rust. The workspace has six crates:

| Crate | Role |
|---|---|
| `ucb-gta6` | The mod loaded into GTA VI: camera, lens, OSD, menu, inputs, collisions sent to Uncrashed. |
| `ucb-uncrashed` | The bridge loaded into Uncrashed: flies the drone, reads its OSD, builds the collisions. |
| `ucb-launch` | Finds Uncrashed, launches it through Steam and loads the bridge into it. |
| `ucb-proto` | The shared-memory protocol between the two. |
| `ucb-loader` | The `winmm.dll` mod loader for larp. |
| `ucb-bench` | A test bench that runs the bridge without GTA. |

```powershell
cargo test --workspace            # tests
& .\tools\install.ps1             # builds and installs into CNF-Larp (larp must be closed)
& .\tools\install.ps1 -Larp <dir> # ... or into another larp folder (LarpCity: no loader)
& .\tools\package.ps1             # builds the release zip into dist\
```

See [`docs/architecture.md`](docs/architecture.md) for how the pieces fit together,
[`docs/re-notes.md`](docs/re-notes.md) for the research notes on both games, and
[`docs/dev-probes.md`](docs/dev-probes.md) for the developer's tools (left out of the released
mod).

## License

[GPL-3.0-or-later](LICENSE). Uncrashed belongs to its developer; GTA VI and Vice City belong to
Rockstar Games. This project contains none of their code or files.
