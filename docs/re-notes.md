# Reverse-engineering notes — Uncrashed (Steam build 26145167)

Exe: `Uncrashed\Binaries\Win64\Uncrashed-Win64-Shipping.exe`, PE `TimeDateStamp` **0x6ADA400D**,
`SizeOfImage` **0x54DB000**. Unreal Engine **4.27**,
Shipping. All addresses are **RVAs** (from the module base). Readings taken on 2026-12-07 with
UE4SS v4.0.0 (MIT licence), installed temporarily then removed; dumps kept outside the repository
(`re-local/`, ignored). No Uncrashed code is copied here: only names, addresses and the
method.

## 1. Global tables and memory layout

| What | RVA | How found / verified |
|---|---|---|
| `GUObjectArray` (`FUObjectArray`) | `0x4E75E40` | UE4SS; verified: `ObjObjects` at `+0x10`, `NumElements` at `+0x24`, chunks of 65,536, 24-byte `FUObjectItem`; the item at the drone's `InternalIndex` does point to the drone |
| `FNamePool` | `0x4E39700` | referenced by `FName::ToString` (`0x13207A0`); `Blocks` at `+0x10`; entry 0 of block 0 = header `0x011E` then `None` |
| `GEngine` (pointer) | `0x4FB9AB8` | the only pointer in `.data` to the `GameEngine` object |
| `UObject::ProcessEvent` | `0x1507CF0` | UE4SS; **index 68** (`0x220`) of the virtual table |
| `UGameEngine::Tick` | `0x2BC8740` | UE4SS; **index 86** (`0x2B0`) of the `GameEngine` virtual table (table at RVA `0x41BF5E8`) |
| `FApp`: unfocused volume (`float`) | `0x4DE6F18` | functions that reference the UTF-16 string `UnfocusedVolumeMultiplier` (read `0x1297390`, write `0x129F070`) |
| `FApp`: "already read" flag of that volume (`bool`) | `0x4DE6F6C` | same read function |

UE 4.27 offsets verified in memory (class `BP_FPVDrone_Pawn_C` walked up to `Pawn`):
`UObject`: `InternalIndex 0x0C`, `ClassPrivate 0x10`, `NamePrivate 0x18` (8-byte FName: comparison
index, number), `OuterPrivate 0x20`; `UField::Next 0x28`; `UStruct`: `SuperStruct 0x40`,
`Children 0x48`, `ChildProperties 0x50`, `PropertiesSize 0x58`; `FField`: `ClassPrivate 0x08` (name
of the `FFieldClass` at `0x00`), `Next 0x20`, `NamePrivate 0x28`; `FProperty`: `ElementSize 0x3C`,
`Offset_Internal 0x4C`. Name entry: 16-bit header, `len = h >> 6`, `large = h & 1`, stride of 2
bytes, block = `index >> 16`, offset = `(index & 0xFFFF) * 2`.

**Choice for the bridge**: RVAs frozen for this build, **validated at startup** (exe recognised by
`TimeDateStamp`/`SizeOfImage`; `FNamePool` that resolves `None` at index 0; `GEngine` object whose
class is named `GameEngine`; plausible `NumElements`). A failure gives `Incompatible`. Byte-pattern
search will come if Uncrashed updates require it.

## 2. Flight lifecycle

- At startup: level `/Game/MainMenu/MainMenu`, mode `BP_MyGameMode_C`, controller
  `BP_MyController_C` (`/Game/BP/MAIN_BP/`), pawn `SpectatorPawn`.
- **`UGameplayStatics::OpenLevel(World, "<name>", true, "")`** is enough: the game mode creates the
  drone **`BP_FPVDrone_Pawn_C`** (`/Game/BASE_FPV_PAWN/BP_FPVDrone_Pawn`), possessed by the controller,
  with the player's **current build** and settings. Native classes: `BP_FPVDrone_Pawn_C` →
  `ABetaflightDronePawn` → `ADronePawn` → `APawn`.
- Levels: table `/Game/AntizeMenu/Logics/LevelName/DT_LevelName` (29 rows). **`Hangar`** (small,
  indoor, `/Game/LEVELS/Hangar`) chosen for phase 1. Hidden levels: `L_BaseBoard`,
  `Stadium_Empty`, `L_BaseLandscape01..04`.
- Removing the scenery: `SetCollisionEnabled(0)` on every `PrimitiveComponent` whose owner
  is neither the drone nor a bridge actor (904 components in `Hangar`).
- Placement: **`ADronePawn::SafeTeleport(Target, Rotation, bSnapToGround, out ValidTarget, out
  ValidRotation, out bGroundSnapped, out bTeleported)`** (native). The Blueprint also has `TeleportTo`
  and `full reset(PlayerPawn)` (puts the drone back at the level start, repaired).
- Arming: virtual button `Arm` (see § 4); state read by `UBetaflightComponent::IsArmed()` and the
  Blueprint property `Armed?`.
- Drone components (Blueprint properties): `betaflight` (`UBetaflightComponent`, at `0x598` in
  `ABetaflightDronePawn`), `DronePhysics` (`UDronePhysicsComponent`), `DroneSound`
  (`UDroneSoundComponent`), `CameraFPV` (`UCameraComponent`), `Motor_Propeller01..04`, `Battery`,
  `RawInputs` (`FDroneControlAxis`: `Throttle, Roll, Pitch, Yaw`, at `0x560`), `PropsDamage`.
- Crash: `ComponentHit` event of the `drone` component (`SkeletalMeshComponent`, root of the pawn).

## 3. Simulation step and frame rate

- UE physics: `bSubstepping = true`, **`MaxSubstepDeltaTime = 0.002 s`**, **`MaxSubsteps = 16`**,
  `MaxPhysicsDeltaTime = 1/30 s`. `UDronePhysicsComponent::bSubstepPhysics = true`.
- Betaflight: **`LoopRateHz = 500`**, `MaxStepsPerTick = 16`, `bStepOnTick = true`,
  `bSubstepPhysics = true`.
- Consequence: the simulation advances in substeps of at most 2 ms; it is complete as long as the
  frame lasts less than 32 ms (**> 31.25 fps**). As with a player, the exact split into substeps
  follows the frame duration.
- Measured: visible, unfocused 320×180 window ≈ **60 fps**; **minimised** window ≈ **144 fps**
  (Δt 6.9 ms), player setting `FrameRateLimit = 0`.
- **Choice**: do not impose a frame rate; Uncrashed keeps its own (the one it would have on the
  player's machine). The bridge only checks that Δt stays under 32 ms and logs it otherwise.

## 4. Inputs

- Radio and gamepads: **SimpleController** plugin (SDL2). Device events arrive through
  `USimpleControllerBPLibrary.onaxisMovedEventDelegate` → `AC_InputsComponent_C::OnAxisMoved` →
  `MoveAxis(axisID, value)` → **`UVirtualAxis`** objects `Throttle`, `Roll`, `Pitch`, `Yaw` of
  `AC_InputsComponent` (controller component, `/Game/BP/MAIN_BP/Components/AC_InputsComponent`);
  buttons: `UVirtualButton` (`Arm`, `Reset`, `Angle`, `Horizon`, `TurtleMode`…).
- The controller (`GetAxis`) applies the calibration (`CalibStickMin`, `CalibStickMax`) and copies into
  the drone's `RawInputs` **every frame** (a direct write to `RawInputs` is overwritten).
- **Raw-axis injection point (replay)**: `UVirtualAxis::UpdateValue(value)` and
  `UVirtualButton::UpdateValueFromButton(bool)`. Verified: `Throttle:UpdateValue(-1)` +
  `Arm:UpdateValueFromButton(true)` arm; `Throttle:UpdateValue(0.4)` makes the drone climb.
- **Recording**: read `UVirtualAxis::GetValue()` of the four axes on every tick.
- On the day of the test, no radio was plugged in (axes unbound, `GetAxisID() = -1`). **To check
  with a real radio**: reading without focus (SDL2 without an SDL window, presumably unrestricted).
  Proven fallback: injection through `UpdateValue`.

## 5. Sound

- Component `UDroneSoundComponent` (voices `WindVoice`, `MotorsLVoice`, `MotorsRVoice`, `FlipVoice`,
  `FlyByVoice`), played through XAudio2.
- **Without focus, sound is muted**: `FApp` unfocused volume at **0** (Unreal's default value).
  Measured by the peak of the process's Windows audio session: 0.009 with focus, **0.000** with the
  window minimised.
- The argument `-ini:Engine:[Audio]:UnfocusedVolumeMultiplier=1.0` has **no effect** on this exe.
- **Fix adopted**: the bridge writes `1.0` into the `float` at `0x4DE6F18` and `1` into the flag at
  `0x4DE6F6C` (§ 1). Do **not** call the `FApp` write function: it also stores the value in
  Uncrashed's configuration, which would be saved on the player's machine. Verified: peak 0.009 with the
  window minimised after the write.

## 6. Player settings

- `OpenLevel` loads the player's settings on its own: controller rates
  (`ADroneControllerBase::RatesSettings`: type 1, RC 190, super-rate 630, expo 0.31 on the day of the
  test), current build, per-device calibration (`FRCData`, `UUCRInputLibrary::LoadRCData`).
- Useful libraries: `UDroneBuildLibrary::DroneBuildFromJson(Json, out FDroneBuild)`,
  `UUCRSaveLibrary` (`LoadSAV`, `FindSavSlots`), `UDroneOSDLibrary::LoadOSDSettingsFromFile`,
  `LoadCurrentOSDName`.
- Loading a build **other than the current one**: unresolved (function applying an `FDroneBuild` to
  the drone still to be found, probably in the `W_DS_Load` menu). Phase 1: current build only.

## 7. Unlocked content

- The mod only offers what the player's own game offers: the regular preset table
  `DT_DroneBuild_Presets` (§ 14) and the player's saved builds (§ 15), nothing locked.

## 8. Collisions coming from GTA

The probes named below are in the developer's version only (`docs/dev-probes.md`).

- `/Script/ProceduralMeshComponent.ProceduralMeshComponent` available. Verified method:
  `UGameplayStatics::BeginDeferredActorSpawnFromClass(World, /Script/Engine.Actor, Transform, 1, nil)`
  → `FinishSpawningActor` → `AActor::AddComponentByClass(ProceduralMeshComponent, false, Transform,
  false)` → `CreateMeshSection(0, Vertices, Triangles, {}, {}, {}, {}, true)`. Default profile
  `BlockAll`, `bUseComplexAsSimpleCollision = true`. The drone falls onto it and rests on it.
- **Winding**: the face is solid on the side where `(c - a) × (b - a)` points (the usual mathematical
  cross product on Unreal coordinates). With the opposite winding, the drone passes through the
  face from above and rests on the underside, from the inside.
- Uncrashed physical materials: to be recorded in phase 3.
- **Measured 2026-12-07** (probe `explore_collisions.rs`, `collisions` in `ucb-explore.txt`):
  - **Collision cooking** of a `ProceduralMeshComponent` section: 2 048 triangles 1.5 ms,
    20 000 triangles 22 ms, 100 352 triangles 131 ms, on the game thread. With
    `bUseAsyncCooking = true` (native bool, set before `CreateMeshSection`) the call takes 2 ms
    and a complex trace hits the mesh 2 s later.
  - **Convex hull**: `AddCollisionConvexMesh` (with `bUseComplexAsSimpleCollision = false`, no
    section) is not hit by a simple trace: unusable as is. Round shapes go as triangles.
  - **Uncrashed's drone is simulated only in flight**: its root (`SkeletalMeshComponent drone`,
    object type Pawn, `QueryAndPhysics`) has `IsSimulatingPhysics = false` while disarmed on the
    ground; the pawn's `SimuPhysics(bSimulate)` switches it. A disarmed, landed drone is
    therefore never pushed, as in Uncrashed itself. `DronePhysicsComponent::TargetBody` is null;
    `FPVDroneOldPhysicsComponent::RunPhysicsV1V2` flies it.
  - **Moving bodies**: the `ProceduralMeshComponent`s are `Movable` by default.
    `K2_SetWorldLocation(bTeleport = false)` moves them as a kinematic target: their
    `GetPhysicsLinearVelocity` is the speed of the move, and a simulated drone resting on a
    rising platform is thrown up and keeps rising after it stops. With `bTeleport = true` the
    velocity stays 0 and the platform rises through the drone without lifting it.
  - A move driven by a coarse clock (15.6 ms ticks, frames of 8 ms) is jerky: the body's
    velocity alternates between 0 and 2.3 times the mean speed, and the drone is thrown that
    much harder. Bodies must move every frame, from a fine clock.
- **Phase 3 bench** (`ucb-bench --city`, 2026-12-08, player's build):
  - A 20 000-triangle mesh built 30 m away while flying (asynchronous cooking, 4 ms budget):
    no hitch beyond the usual ones of the start (155-244 ms in the first 3 s, with or without
    the city), frames of 8-14 ms after.
  - Restitution: an armed drone resting on a platform raised at 3 m/s for 0.4 s leaves at
    5.9 m/s, about twice the platform's speed, as `(1 + e) v` with `e` close to 1. A GTA car
    throws the drone the same way an Uncrashed object would.
  - Idle thrust: armed, throttle at minimum (airmode), the player's build climbs to a steady
    10 m/s once in the air: its idle thrust is about its weight. Releasing the injected `Arm`
    button does not disarm: the button toggles on a press.
  - Complex line traces down through a closed `ProceduralMeshComponent` also hit its inner
    (back) faces: under the platform, the first surface is its top and the next one its
    bottom. A trace starting inside a box shape (the bridge's own floor) finds the box's
    bottom: the ground measures ignore the bridge's own shapes.
- **Uncrashed's reset** puts the drone back at the level start (`full reset`), whatever GTA's
  ground is there: in game (2026-12-08) the drone fell under GTA's ground after a respawn
  without a saved respawn point. The bridge records where the drone was when the level loaded
  and undoes a one-step jump to that point (placed again at the takeoff point).
- **GTA's collision flags** (probe `bounds_probe.rs`, in game 2026-12-08): a GTA VI composite
  holds at `+0x88` one 16-byte entry per child, its type flags (`u64`) then its include flags
  (`u64`, the types it stops). Seen where the drone met invisible floors and obstacles:
  - map: `0x3c`/`0x3e`/`0x1c`/`0x20`/`0x2010` include vehicles (the mover collision);
    `0x2` include `0x610000`/`0x710000` (bullet and camera meshes over whole blocks), `0x10`
    include `0x800000` (AI cover), `0x8000000` (river surface), `0x40000000` (pedestrian stair
    ramp), bit 47 include `0x210000` (2 km composites, projectiles only) do not;
  - cars: the mover BVH includes vehicles; a "cover" shell (`0x10`), a whole-body box (type
    and include 0) and the detailed bullet BVH (include `0x1000002610000`) do not;
  - pedestrians: the mover box and the ragdoll capsules include everything (`u64::MAX`); the
    other ragdoll and weapon pieces do not.

  A child is read only if its include flags have a vehicle type (bits 6-8, `0x1c0`).
- **Streaming around the drone** (perf log, in game 2026-12-08): GTA stores a position as a
  32 m cell (truncated toward zero) plus the position within it.
  - The **camera** written in its own cell: the map's models load where the drone looks (kept
    in the takeoff cell, the city was LOD-only past about 140 m).
  - The **static collisions** load around the **character**, not the camera: with the
    character back at the takeoff, 4 composites remain around the drone instead of 76.
  - The hidden character **written in its own cell** (raw write of the position and cell):
    GTA hung twice, 220-280 m from the takeoff, after the collisions around the drone
    collapsed. The game's own change of cell does bookkeeping a raw write skips.
  - The hidden character **kept in the takeoff cell**: no hang; GTA leaves the written
    position alone up to about 160 m, then from about 200 m moves the character back to the
    takeoff point on every frame (drift measured equal to the distance, up to 987 m). The
    collisions around the drone then load and unload in turn, and GTA's system pause flag
    flips about 10 times a second (its world stutters, Uncrashed does not).
  - **Hangs**: four flights hung larp 180-275 m from the takeoff (Windows: "larp.exe stopped
    interacting"), with the character in either cell form. In the two with larp's log,
    `larp_gpu::regions` logged an ERROR ("a window of title memory outside buffers is made
    partly over a buffer the GPU owns") within a second of the last frame; in the last one
    the character had just been pulled back 224 m. The mod then kept the hidden character
    within 150 m of the takeoff (until the game's own move, then the streaming focus of § 17
    replaced hiding the character altogether).
  - Focus search (`game/focus_probe.rs`, removed on 2026-12-12 once the focus of § 17 was
    found; in the git history): about 40 globals of the image follow the
    character's position within 3 m on foot and in flight (copies), two follow the camera;
    none tells the streaming focus apart.
  - Character copies search (`game/ped_probe.rs`, probe file; removed with the focus
    search): the copies of the character's position in their structure and one pointer away
    that follow them on foot; in flight,
    those that stay at the takeoff while the mod holds the character elsewhere are the ones
    the game may put them back at (presumably their physics).
  - Experiment (`game/ped_experiment.rs`, probe file; removed once the game's own move worked,
    kept in the git history): once such copies are named (two
    reports, character held 30 m or more away), they are written with the held position on
    each frame and the 150 m radius is lifted; a pull-back over 30 m gives their bytes back
    and stops it for the session; landing gives them back too.
  - First run (session 2026-12-08 07:52): five copies follow the character on foot —
    `ped+0x70` (in-cell, the one the mod writes), `[ped+0x28]+0x190` (in-cell),
    `[ped+0x38]+0x80` (in-cell) and `+0x90` (absolute), `[ped+0xf0]+0x0` (absolute). In flight
    `[ped+0x38]+0x80` and `[ped+0xf0]+0x0` stay at the takeoff. Written for 0.45 s, the
    structure at `[ped+0x38]` (presumably the physics instance) was rebuilt by the game at the
    written point (its pointer changed) and stayed there; from then on the game pulled the
    character towards it on every frame (40-160 m) and loaded no static collisions around them
    (138 → 0) for the rest of the session, LODs even at the takeoff. A raw write of the
    physics position is not a way to move the character; the experiment is now opt-in only.
  - Readers' trace (`game/read_trace.rs`, probe line `trace-readers`, 2026-12-08): hardware
    data breakpoints on every thread for 5 s on foot; about 400 instructions touch the
    position and its copies, on about ten threads. Only three write, each about once a frame:
    the physics thread writes the physics instance's matrix (`0x140db8cf0`, `[ped+0x38]+0x70`),
    another thread copies its last two rows into the character's matrix (`0x14011d0a0`,
    `ped+0x60..0x80`), the third writes `[ped+0x28]+0x180`. The character's position is a copy
    of the physics one, made every frame: this is what puts the character back where the
    physics is.
  - `[ped+0xf0]` is the absolute-position cache read by the entity virtual "get absolute
    position" (`0x1450b6bf0`, slot 39 of the entity tables): the cache when its 4th word is
    not zero, otherwise computed from the cell and the position within it.
  - Eight slots further (47), "set position" (`0x1452ae150` base, `0x141a57430` the override
    most entities use: base call, then two notifications by entity id), arguments: entity,
    absolute point, update world, update physics, warp. It splits the point into the 32 m
    cell (truncated toward zero) and the position within it and writes them at `+0x70`, then
    with "update world" calls the virtual at `+0x1a0` (world grid), with "update physics" the
    virtual at `+0x1c0` (physics object, given the warp flag), then notifies; with "warp", a
    move over 1 m also calls the virtual at `+0x330`. The mod calls it through the
    character's own table (checked against these addresses, `game/game_move.rs`): the
    character follows the drone without the 150 m radius while the game keeps them where they
    are put (three pull-backs over 30 m in a row bring the radius back for the flight).
  - First flights with it (two sessions 2026-12-08, about 8 min of flight, far from the
    takeoff): the game never pulled the character back (233 samples, 0 m), static collisions
    stayed loaded around the drone (up to 143), detailed models loaded, no hang. It is now the
    default; the raw write is kept only for a table that is not the expected one.

## 9. Feasibility without rendering

- `steam.exe -applaunch 1682970 -nullrhi -unattended -nosplash`: Uncrashed starts, Steam accepts the
  arguments without a dialog box, the drone flies.
- **But aerodynamic drag disappears**: `UDronePhysicsComponent::GetDragAreaCm2()` = **0** in
  flight, and the drone climbs at **22.9 m/s** instead of 15.9 m/s (same test: throttle 0.9 for 1.5 s). Drag
  is estimated from **render captures** of the drone model (`SC_AreoDrag`, `SC_NormalDrag`
  of `BP_DroneCustom`, `UUCRPhysicsLibrary::EstimateAeroFromNormalRT`), which do not exist without rendering.
- FPV camera: `CameraFPV.FieldOfView = 143.64°` (rendered field), `FOVcam = 113°` (Blueprint),
  `FpvCamAngleDegrees = 0` on the day of the test.

## 10. Adopted mode: reduced rendering, minimised window

- Arguments: **`-windowed -ResX=320 -ResY=180 -unattended -nosplash`**, then the bridge **minimises the
  window** as soon as possible.
- Measured in this mode (window minimised **before** the drone appears): drag **51.43 cm²** at
  15.89 m/s, climb **15.89 m/s**, identical to normal rendering (51.5 cm², 15.89 m/s). Δt 6.9 ms.
- Cost (visible 320×180 window, full `Hangar` level): ≈ 1.7 cores, 7.6% of the graphics processor,
  2.1 GB of video memory, 1.5 GB of memory. To reduce in phase 2 (hidden scenery).
- Pause: `UGameplayStatics::SetGamePaused(World, true)` freezes the drone (0.00 cm drift over 2 s).

### 10.1 Off screen (`-RenderOffScreen`): no frame reachable

- Nothing is presented: 0 `IDXGISwapChain::Present` and 0 `Present1` calls in flight.
- d3d11 gives each device its own immediate-context table: a hook on a dummy device's table never
  sees the engine's draws (`ClearRenderTargetView` hooked: 0 calls). The frame cannot be taken
  there.

### 10.2 Adopted since 2026-12-07: OSD image mode (`-ucbosdimage`)

- Visible window, **cloaked** (`DWMWA_CLOAK`, `WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`), never
  minimised (a minimised Unreal window stops drawing).
- **Never presented**: the `Present`/`Present1` hook returns `S_OK` without presenting. Presenting a
  background window throttles Uncrashed to about 55 frames per second within ~10 s; not presenting
  keeps about 144 (measured over 180 s, bench `--osd-image`).
- `GameplayStatics::SetEnableWorldRendering(false)` on the drone's world: the back buffer then holds
  only the UI over transparent black (`R10G10B10A2_UNORM`: 2 alpha bits, 4 levels).
  `r.DefaultBackBufferPixelFormat=0` through `-ini:` or `-dpcvars=` is ignored by this build.
- Size: Uncrashed is not DPI-aware. With Windows scaling it refuses a window larger than the
  desktop it sees and falls back to 1280x720 (`-ResX=1920` at 125 %). `-enablehighdpi` is ignored.
  It is therefore asked for the screen size as a DPI-unaware program sees it: 1536x864 for
  1920x1080 at 125 %, which is what the player sees in Uncrashed itself. `r.SetRes` also resizes
  it, but it stays clamped the same way.
- The shared ring: 4 textures (`D3D11_RESOURCE_MISC_SHARED | SHARED_NTHANDLE`) and two shared
  `ID3D11Fence`s (*written*, *read*), all exported by name in the `Local` namespace
  (`ucb-osd-<pid>-<generation>-...`). They open in D3D12 with `OpenSharedHandleByName`; checked
  in-process and across processes (bench). Slots are claimed through `ucb_proto::OsdImage`, so
  neither side ever waits: 17,040 bench claims, 0 slots rewritten under the reader.
- `Present`'s original must be stored **before** the slot is patched: a frame may be presented in
  between.

## 14. Drone presets, rates and licences (phase 2b, explored 2026-12-07)

Read with the bridge's exploration tool (`crates/ucb-uncrashed/src/explore.rs`, active only when
`ucb-explore.txt` sits next to the bridge DLL), runtime reflection only.

- **Official drones**: data table `/Game/BASE_FPV_PAWN/DroneParts/DataTables/DT_DroneBuild_Presets`
  (row struct `DroneBuildPreset`: `Build` (`DroneBuild`) at 0x8, `Icon` (`Texture2D`) at 0x230).
  7 rows: `air65`, `AIR75`, `METEOR75`, `KM`, `5race`, `5freestyle`, `7Msurfer`, each with an icon
  `/Game/BASE_FPV_PAWN/DroneParts/DataTables/ICNPresets/T_*`. Only this table is read.
- `DroneBuild`: `Name` (FText) 0x0, `BSC_Name` (6 part row names: frame, battery, camera, motor,
  propeller, payload) 0x18, `ADV_Settings` (19 floats) 0x28, `Type` 0x38, ..., `CustomPID` 0x70.
  User builds are `SaveGames\Drone\User\<name>\<name>.drone`; `DroneBuildLibrary::DroneBuildFromJson`
  / `DroneBuildToJson` and `AsyncActionLoadDroneBuild::LoadDroneBuildAsync(FilePath)` handle them.
- `UDataTable`: `RowStruct` at 0x28, `RowMap` at 0x30 (elements of 24 bytes: FName key, row pointer).
- **Rate types**: `ERatesType` Betaflight=0, Actual=1, Raceflight=2, Kiss=3, Quickrate=4.
- Live rates: `BetaflightComponent` `RatesType` 0x178, `RollRates`/`PitchRates`/`YawRates`
  (`BetaflightAxisRates`: `RcRate`, `Rate`, `Expo`, `RateLimitDegS`) 0x17c/0x18c/0x19c,
  `ThrottleMid` 0xf0, `ThrottleExpo` 0xf4, `ThrottleHover` 0xf8, `bQuickRatesRcExpo` 0x1ac.
- **Applying rates works**: `BP_MyController_C::Set Betaflight Rates(S_Rates: DroneRatesSettings)`
  writes them to the live drone (checked: every field lands, player files unchanged).
  `DroneRatesSettings` (0x34 bytes): `SRate` roll/pitch/yaw (-> `Rate`), `RcRate` x3 (-> `RcRate`),
  `Expo` x3, `ThrMid`, `ThrExpo`, `ThrHover`, `RatesType` (u8 at 0x30).
- In bridge mode the drone does **not** fly with the player's saved rates: 3 s after it appears it
  has Actual 190/630/0.31 on all axes (the player's `CurrentRatesSlot.sav`: Actual, roll 400/50/1.0,
  yaw 600/60/0.56); `BP_MyController_C::LoadRates()` changes nothing there. The mod must apply its
  rates itself after each takeoff.
- **Save location**: Uncrashed migrated its saves to `%APPDATA%\Uncrashed\<SteamID>\` (same layout:
  `CurrentRatesSlot.sav`, `rates\`, `Drone\`, `OSD\`, `RC\`, `Settings\`), listed in
  `Saved\SaveGames\migrated_paths_<SteamID>.txt`; the old `%LOCALAPPDATA%\Uncrashed\Saved\SaveGames`
  is left as it was. The "190/630/0.31" seen on the live drone are the player's rates (preset
  "User"), read from the new location. Throttle mid / hover / expo are not in that save.
- Rate saves: `CurrentRatesSlot.sav` (per axis `Rate`, `RCrate`, `RCExpo`, `RatesTypes`, preset
  name) and `rates\*.sav` (12 floats: roll/pitch/yaw x (rate, RC rate, expo), type, throttle mid,
  throttle expo).
- **Loading an official preset works** (checked in flight, player files unchanged):
  `BP_MyController_C::Load Ranked Race Presets(RowName)` makes Uncrashed compute the build into
  `RankedRaceBSC` (6 parts), `RankedRaceSettings` (`DroneSettings`, 0x2b8 bytes: the physics model
  from the parts) and `CurrentLoadedRankedRace`; then
  `Set And Apply Drone Settings(BSC_Array, CustomDrone, reset battery state?)` with those values
  turns the live drone into it (METEOR75 -> air65: 36000 KV, 1S 320 mAh, 25 g, "Air 65 II
  Champion"). The rates set before are kept; the bridge applies them again anyway. The mod never
  builds a `DroneSettings` itself.
- Display names: `Build.Name` (`FText`) does not read with the `FTextData` + 8 layout in this
  build; the bridge names each preset after its icon (`T_KayouMini` -> "Kayou Mini"), else its
  row.

## 15. Flight settings and user builds (phase 2b, explored 2026-12-07)

Read with the exploration tool (`search` and `drones` in `ucb-explore.txt`). Runtime reflection
only, everything in memory, and the bench checked that the player's files were unchanged after
every run.

### Settings, found and changed in flight

- **Infinite battery**: `DroneControllerBase::SimulateBattery` (`bool`, 0x5a4). The player's value
  is `true`, meaning the battery is simulated. Writing `false` in memory works.
- **Propeller damage**: `DroneControllerBase::PropellerSensitivity` (`EDamageSensitivity`, 0x5a5).
  - The values are `None`=0, `Low`=1, `Medium`=2, `High`=3; the player's is `Medium`.
  - Writing it in memory works.
  - Uncrashed's options call it "damage sensitivity" (`W_TemplateUI_DamageSensitivity`).
- **Camera angle**:
  - The drone's `AngleCamFPV` (0x690) holds the angle.
  - `BP_FPVDrone_Pawn_C::SetAndApplyCamAngle(AngleCamFPV)` changes it in flight: 25 → 40 was
    checked.
  - `GetAngleCamFromSave()` returns the player's saved angle (25).
  - The build also carries an angle: `DroneSettings::AngleFPVCam`.
  - `SetAndApplyCamAngle` leaves the save alone: after `SetAndApplyCamAngle(40)` and a level
    reload, `GetAngleCamFromSave` still returns the player's 25, and no file changed.
  - The controller's `MinCamTilt` / `MaxCamTilt` give the range, and the radio can tilt the camera
    (`OnCamTiltChangedInput`).
- **Drone volume**:
  - Uncrashed's "Effets/Son du drone" setting (`W_TemplateAudio_C`, `SettingName` 2,
    `SoundValue` 0.602 for the player).
  - It drives sound class `SC_Effects` through mix `SM_Effects` (`/Game/AntizeMenu/Sounds/ClassesAndMixes/`).
  - The other settings are master (`SC_Master`, 0.131), ambient (1) and music (0).
  - `GameplayStatics::SetSoundMixClassOverride` + `PushSoundMixModifier` accept the call. The
    audible effect is **not measured yet**: the bench's session meter reads 0 while the drone is
    disarmed (motors silent).
  - `SettingName` of the volume widgets: 0 master ("Volume général"), 1 ambient, 2 effects,
    3 music. In game (2026-12-08) the drone stayed quiet with the mod's volume at 100 %: the
    master volume (0.131) multiplies it. The bridge now sets the effects override to the mod's
    volume over the master (in memory); to confirm by ear.
- **Respawn point**: the virtual button `SaveLocation`, next to `Reset` in `AC_InputsComponent`.
  The player's device saves (`RC_*.sav`) hold no key for it.
- **When to apply**: the controller's `SettingsLoaded` turns true once Uncrashed has loaded the
  player's settings. What the bridge applies before that would be overwritten. Uncrashed's own
  values are read once per controller, before the mod applies its own.

### User builds

- `DroneBuildLibrary::DroneBuildFromJson(Json, out OutBuild)` parses a `.drone` file. The result
  is 0x228 bytes, the same size as a preset row's `Build`.
- `W_DroneSettings_C::LoadDrone1(DroneBuild, SaveCurrent?, Folder, force calc areoDrag)`, the
  menu's own loading, runs in flight but changes nothing: neither the widget's build nor the
  drone.
- `BP_MyController_C::Load Ranked Race Presets(RowName)` takes only `RowName`. `ADV Settings` and
  `BSC Name` are locals.
  - It reads the row through `BPL_Functions::Get DT DroneBuild Presets`, computes the parts
    (`LoadComponents - Calc Drone Data`, `SettingsToPhysicsModel`) and writes
    `RankedRaceBSC` / `RankedRaceSettings`.
  - **It does not compute again when `RowName == CurrentLoadedRankedRace`.** That field was
    already `5race` when the bench started. Writing `None` into it forces the computation.
- With a preset row's `Build` replaced in memory by the user build (and put back afterwards), the
  computation uses the user build's parts, giving 21000 KV, 580 mAh and 55.68 g. **But it is not
  what Uncrashed flies for that build.** Against the same build loaded by Uncrashed itself,
  81 of 329 fields differ:
  - `CenterOfPressure` is up to 5× smaller;
  - `PID` / `PIDamount` / `PropwashAmount` are 0 / 0 / 0 instead of 2 / 0.3 / 0.61;
  - the display name is "All default" in Uncrashed's version.

  The menu computes the aerodynamics with the 3D drone (`BP_DroneCustom`, "force calc
  aeroDrag"), and the preset computation does not. **Not usable** for user builds: the flight
  would not be Uncrashed's.
- **Through Uncrashed's drone menu (adopted).** The options widget `W_Options_C.W_DroneSettings`
  lives in flight. It is the instance whose `CustomDroneRef` holds the hangar's
  `BP_DroneCustom`; the widget's blueprint default has none.
  - Its `LoadDrone1(DroneBuild, SaveCurrent?, Folder, force calc areoDrag)` loads any build,
    computes it with the 3D drone and applies it to the flown drone within 2 s.
  - With `SaveCurrent?` off, `Current.drone` keeps its size and date, and the bench sees every
    player file unchanged.
  - **The player's saved Meteor**, loaded after the AIR65, gives back exactly the flight
    Uncrashed computes for its own current build: 0 of 329 fields differ.
  - **The AIR65**, loaded the same way, stays applied, with its aerodynamics and PIDs
    (`PIDamount` 0.3, `PropwashAmount` 0.61, against 0 / 0 through the preset computation).
  - The bridge uses this path for saved builds and official drones. The preset computation is
    kept for official drones as a fallback, should the menu be missing.
- **Official drone requested by the bench**: "official drone applied" appears in the log, yet
  5 s later the flown drone has the current build's values (display name of the preset, physics
  of the current build). To check in GTA, where the preset is applied at takeoff.

## 16. Map edge and range (measured 2026-12-12)

Measured with the range probe (`range_probe.rs`, `docs/dev-probes.md`): the drone placed 100 m
up at growing distances along X in the hangar, the values read through reflection.

- The level's `AMapSettings` actor (the pawn's `MapSettingsRef`) holds a map box (`Box`,
  `BoxSize2D` 525 × 675 m in the hangar) and `MaxDistance` (18 000 cm in the hangar).
- `GetOutOfMapRatio(WorldPos)` is the distance to the box (`Get distance to Map Box`, negative
  inside) over `MaxDistance`, 0 inside. The pawn's `Base_SignalLoss` and `Final Video Signal
  Loss` follow it (500 m out: 2 268 cm from the box, ratio 0.126, signal loss 0.126), plus a
  flicker of a few hundredths.
- Ratio 1 or more: the drone is sent back to the level's start within 0.5 s (800 m out:
  32 268 cm from the box).
- With `MaxDistance` set to 1e9 cm in memory, the drone stays at 30 km (ratio 0.003, signal
  loss 0.001). The bridge does so for every flight (`map_limit.rs`), checked every second.
- `SetOverrideSignalStart`, `OverrideSignalStart` (0 in the hangar) and the controller's
  `VideoSignalLoss` (0) were not needed.

## 17. Streaming focus (read 2026-12-12)

The world (map models, static collisions, population) streams around a focus point. Global
`0x14ab56f20`: `u32` mode (0: the player, 1: an entity, 2: a position), `u32` entity handle,
then the position at +0x10 and a velocity at +0x20 (`f32 × 4` each).

- `0x14275ff60` `SetFocusPosAndVel(const float4* pos, const float4* vel)`: writes mode 2 and the
  two points (both 16-aligned). `0x145885500` `ClearFocus()`: writes mode 0. `0x14275ff10` sets
  mode 1 from an entity.
- `0x144f8c5c0` reads the focus point: the entity's position (cell + position within it,
  converted to absolute) in modes 0 and 1, the stored position itself in mode 2. The stored
  position is therefore **absolute** world metres, the same frame as the converted one.
- Only start-up (`0x145ebac70`) and these functions write it; the game's scripts reach them
  through their focus commands. The noclip-fpv-drone mod (same build) uses this focus to fly far
  from the character; its published addresses were checked against this image's bytes.
- The mod sets the focus to the drone (absolute position, velocity) on every flying frame and
  clears it at landing and after a panic; the character stays at the takeoff (`stay.rs`).

## 18. UI draw list (read 2026-12-12)

Each frame the game draws the movie components of its UI draw list, in order.

- List at `0x1474f76a8`: `{u32 capacity, u32 count, Component** items}`, lock at `0x1474f7688`
  (recursive: `0x140004b40` enter, `0x144d9dab0` leave).
- `0x14102d7c0` `Register(component, u8 flag)` and `0x14102d8e0` `Unregister(component)` take
  the lock themselves (the unregister's first instructions pin the lock and the count).
- A movie component (208 bytes, class `0x1461b4fa0`, pinned by its constructor `0x1419c36e0`):
  name (`char*`, "hud", "minimap"...) at +184, the flag it is registered with (`u8`) at +205.
- The game draws several components under one name (in game 2026-12-12: four "hud" and two
  "minimap" on the list at once); each one hidden must be registered again at landing.
- Taking "hud" and "minimap" off the list hides GTA's HUD; the game registers them again when
  that part of its UI comes back, so the mod checks twice a second. Same data as the
  noclip-fpv-drone mod, checked in this image.

## 19. Autosaves (read 2026-12-12)

- The autosave command's handler (`0x144461180`, its 64-bit hash `0xc558fb942845f764` in its
  bytes) calls `0x1444817f0`: refused if a save is busy, if the profile's byte at +0x410 is not
  1, or if the byte `0x149df77c0` is non-zero; otherwise it queues the save (`0x1428bb500`,
  called from nowhere else in code).
- `0x149df77c0` ("saving off") is set by the game in some failure paths and read by the
  save-menu check `0x1406ae8c0` and two more script commands (hashes `0x91c7dc428878e14f`, which
  returns it, and `0x84760ffbba83e5af`, which checks it first).
- The mod sets it on every flying frame and gives back the value it found at takeoff when the
  flight ends or after a panic: autosaves asked during a flight are refused, none is written.
