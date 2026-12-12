# Architecture

How the mod is put together, for those who want to read or change the code. The player's side
is in the [README](../README.md).

## Two processes, one shared memory

```
GTA VI (larp)                                   Uncrashed (Steam)
┌──────────────────────────────┐                ┌──────────────────────────────┐
│ winmm.dll (ucb-loader)       │                │ ucb_uncrashed.dll (bridge)   │
│   loads mods\*.dll           │                │   flies the drone, each tick │
│ ucb_gta6.dll (the mod)       │  shared memory │   reads its OSD              │
│   menu, camera, lens, OSD    │◄──────────────►│   builds GTA's collisions    │
│   inputs, collisions to send │   (ucb-proto)  │   applies the mod's settings │
└──────────────────────────────┘                └──────────────────────────────┘
        │ ucb-launch: finds Uncrashed, launches it through Steam,
        └────────────► creates the shared memory and loads the bridge into it
```

- **`ucb-loader`** is a `winmm.dll` proxy: larp loads it, it forwards the real `winmm` calls and
  loads every DLL of `mods\` (not its subfolders, so the bridge in `mods\ucb\` is left alone).
- **`ucb-gta6`** starts a thread when loaded, waits for the game, then hooks the frame
  presentation (menu and OSD drawn with egui on D3D12) and the camera.
- **`ucb-launch`** finds Uncrashed in the Steam libraries, launches it through Steam (so Steam
  sees a normal launch of a game the player owns), creates the shared memory and loads
  `ucb_uncrashed.dll` into it. Uncrashed's window is made small and kept in the background.
- **`ucb-uncrashed`** works through Unreal Engine's runtime reflection (objects, properties and
  functions by name). It starts a flight, feeds the drone the player's controller, steps the
  simulation in time with GTA, and publishes the drone's state.
- **`ucb-proto`** is the protocol: the drone state (seqlock), a command ring from the mod to the
  bridge, the OSD image, and the collision shapes. Units and axes are Unreal's; the mod converts.

## One frame of flight

1. The bridge publishes the drone's position, orientation, velocity and OSD.
2. The mod converts them to GTA's world, puts GTA's camera there, and draws the OSD and the lens.
3. The mod reads GTA's collision shapes around the drone and sends the new ones to the bridge,
   which builds them in Uncrashed's world.
4. GTA's streaming focus is set on the drone, so that GTA loads the city around it. The player's
   character stays at the takeoff point (put back with GTA's own positioning function if pushed
   or falling); GTA's HUD is off its draw list and its autosaves refused until landing. During a
   load the focus and the HUD are left to GTA, and if GTA moves the character itself the flight
   ends.

## Principles

- **Nothing from Uncrashed in the repository**: no code, shader, picture or file. Drone pictures
  are drawn by the player's own Uncrashed at run time; the lens is a generic one fitted to
  captures (`docs/testing/lens.md`).
- **Player's files are never written**: Uncrashed's and GTA's settings are changed in memory only.
  The mod's own settings live in `%APPDATA%\ucb-gta6\settings.toml`.
- **Only what the player owns**: the mod offers the drones the player's Uncrashed offers.
- **Fail safe**: everything running in a hook is guarded; a fault gives back the camera, the
  inputs and the character, then turns the mod off for the session.

## Where to look

| Topic | Files |
|---|---|
| Menu | `crates/ucb-gta6/src/menu.rs`, `overlay/` |
| Flight on GTA's side | `crates/ucb-gta6/src/flight.rs`, `game/state.rs` |
| Camera, lens | `crates/ucb-gta6/src/game/camera.rs`, `view.rs`, `shaders/lens.hlsl` |
| GTA's collisions | `crates/ucb-gta6/src/world/`, `game/bounds.rs` |
| Character kept home, world streamed around the drone | `crates/ucb-gta6/src/game/stay.rs`, `game/stream_focus.rs`, `game/game_move.rs` |
| GTA's HUD and autosaves during a flight | `crates/ucb-gta6/src/game/hud.rs`, `game/saves.rs` |
| Flight on Uncrashed's side | `crates/ucb-uncrashed/src/session.rs`, `drone.rs`, `city.rs` |
| Game addresses and research | `docs/re-notes.md` |
| Developer's tools | `docs/dev-probes.md` |
