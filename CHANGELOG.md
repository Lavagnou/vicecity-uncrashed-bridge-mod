# Changelog

## 0.2.1 — 2026-12-12

- **GTA's HUD always comes back after a flight**: GTA draws several pieces of its HUD under
  the same name, and only one of each came back at landing, so the HUD could stay missing
  until the game was restarted. Every piece hidden in flight is now put back.

## 0.2.0 — 2026-12-12

- **Your character stays where they stood**: GTA now loads the city around the drone itself
  (its own streaming focus), so the character is no longer moved under the ground below the
  drone. Nothing the drone flies over can reach them any more: no drowning over water, no
  mission marker, cutscene or new area set off, no story progress. They stay visible: fly
  around them. If they are pushed or fall, they are put back. If GTA moves them itself (a
  respawn after a death, a save loaded), they are left where GTA put them and the flight ends.
  During a load in flight, GTA streams and builds its HUD as it wants.
- **GTA's HUD is hidden in flight** (minimap, weapon, prompts): it no longer shows behind the
  OSD, and comes back at landing.
- **No autosave while flying**: GTA's autosaves are refused for as long as the FPV mode lasts and
  allowed again as soon as it ends, so quitting the game always leaves your save as it was before
  the flight. Nothing is written to disk.
- **Uncrashed started and closed for you** (Settings tab, **Uncrashed in the background**, both
  off by default):
  - **Launch with GTA**: Uncrashed starts in the background as soon as your game is loaded, so
    your first takeoff is instant.
  - **Close after a while**: Uncrashed closes by itself after the number of minutes you choose
    without FPV mode, to get its memory back; it starts again at your next flight.
  - And **Close Uncrashed** in the Flight tab closes it right away.
- **Updates tab**: what's new in each version, and an **Update available** badge at the top of
  the menu when a newer one is out, with a button that opens the releases page. The mod asks
  GitHub for its releases once per game session (nothing else is sent) and never downloads or
  installs anything itself.
- **Smaller menu text**: at 100 %, the menu's text and controls and the mod's messages are three
  quarters of their old size; the menu window keeps its size on screen. The size setting goes
  from 75 % to 130 % (130 % is about the old size). The menu's version is shown at its bottom.

- **Analog video**: Settings tab, FPV view card, **Video**: Digital (the image as rendered) or
  Analog: noise, colour bleed, a soft picture and now and then a glitch (dashes, rows shifted,
  bands of colour), measured on Uncrashed's own analog video. Taken from Uncrashed at the first
  flight, like the other settings; Uncrashed's OSD follows the choice.

- **No range limit**: about 800 m from the takeoff point, Uncrashed's map edge faded the
  OSD's signal, cut it, then sent the drone back to the start. The edge is lifted in memory for
  every flight: the drone flies across GTA's whole map with a full signal.

- **Signal screen while FPV mode starts**: from the moment FPV mode is asked for until the drone
  answers the sticks, the screen shows an analog receiver's static, "searching for video
  signal" and what the start waits for (Uncrashed starting, the drone placed, the drone loaded
  with its build and the player's rates, the video coming), then the signal locks and the static
  fades out: the drone answers as soon as the picture shows. No more frozen picture, OSD tied to nothing
  and drone jumping back to its takeoff point; the character stays still behind it.
- **The ground under the drone at takeoff**: on every takeoff after the first, the ground was
  never found under the drone held at its takeoff point (snapped onto it, the ground probe
  started on the surface and took it for the inside of a solid): it was held the full 5 s, slow
  to start and sometimes went through the ground. The probe now starts just above the drone.
- **Only Uncrashed's OSD**: the simplified OSD the mod drew when Uncrashed's image was late or
  stopped (the F11 menu pauses Uncrashed) is gone. Uncrashed's image stays, frozen while it is
  paused.

- **Uncrashed's own files are never written**: flying with the mod's controls, Uncrashed could
  save a device's bindings as the mod had set them aside in its memory, and the player found them
  gone in Uncrashed. The Uncrashed the mod launches can no longer write, move or delete anything
  in the player's Uncrashed saves and config; it still reads them. If this protection cannot be
  set up, the mod does not fly that Uncrashed (shown as incompatible in the menu).
- **Back to Uncrashed's own settings in flight**: after flying with the mod's controls,
  choosing Uncrashed's own settings again in the menu left the sticks dead. Uncrashed's bindings are now put
  back exactly as they were.
- **Arming after a first flight with the mod's controls**: when Uncrashed saw the radio only
  after the mod's controls took over, the end of the flight left Uncrashed's arm switch unbound,
  and the next flight armed by itself, could not be disarmed and shook. The bindings Uncrashed
  makes during the flight are now the ones put back, and an unbound one is never put back.
- **Flying with the mod's controls**: the drone armed by itself as soon as the throttle was
  down, then shook and spun, even with the sticks centred. The radio's buttons now keep
  Uncrashed's own bindings and range; the mod only takes over the sticks.
- **The mod's controls are read at the device's pace** (every 2 ms in flight), not once per GTA
  frame.
- **LarpCity** (1.3.0) supported, besides the CNF build of larp: it loads the mod by itself, no
  loader needed (see the README's installation).
- **Gamepads and radios** are listed and read under LarpCity too: the mod reads them itself
  (DirectInput, XInput for the menu) when the launcher has no SDL. Radio axes are read by their
  type (a RadioMaster TX15's throttle was missed).
- **The drone is silent while Uncrashed is paused**: after the FPV mode stopped, its motors could
  be heard for as long as Uncrashed stayed open.

## 0.1.0 — first public version

- Fly Uncrashed's drone in GTA VI (larp): Uncrashed runs in the background and simulates the
  drone; GTA's camera follows it, with Uncrashed's own OSD and an FPV lens.
- Collisions with GTA's city (buildings, ground, props) around the drone, as far as you fly.
- F11 menu (mouse or gamepad): start/stop FPV mode, official drones and saved builds, rates,
  controls with stick calibration, FPV view and flight settings, all imported from Uncrashed the
  first time and kept by the mod.
- A key, button or radio switch to start and stop FPV mode.
- Your character is hidden underground during the flight and comes back where you took off.
