# Six VR 0.9.8 — Standalone PCVR Mod

A standalone PCVR (**OpenXR 1.0 + DirectX 12**) stereoscopic VR mod built on **[larp-vr (`egaliTechnology/larp-vr`)](https://github.com/egaliTechnology/larp-vr) v0.9.5**, which runs on **[VODKA (`skuza-oss/vodka` v0.7.3)](https://github.com/skuza-oss/vodka/releases/tag/v0.7.3)** / **[LC (`larp`)](https://github.com/LC/larp)** and was inspired by **[VIVR (`thenayr/vivr`)](https://github.com/thenayr/vivr)**.

**AER + PureDark AFW + DLSS FG** is the default for new profiles. Existing profiles keep their selection. Change it in **F10 → VR → Stereo Projection**. This release builds on [Rivas1985’s v0.9.6 changes](https://github.com/Rivas1985/larp-vr/releases/tag/v0.9.6). See [VR setup and troubleshooting](VR-README.md).

> **No original game files are included.** Supply your own game files (`Game` folder). The core components — `larp.exe`, DirectX 12 Agility SDK, all 4 NVIDIA-signed DLSS DLLs (SR, RR, FG, DLSS 5 NR), AMD FSR 3.1.6, and replacement shaders — are bundled in the standalone release zip.

---



## LarpCity VR 0.9.360 (beta, on larp-vr v0.9.36)

larp-vr v0.9.36, with [Tigermaster's](https://github.com/tig3rmast3r) Native Stereo, plus the performance work and defaults of this fork.

### Performance
- **Deferred Command Lists now work together with per-eye RT lighting and with Native Stereo.** v0.9.36 turns them off in both. They spread the game's rendering work over more processor threads, so the graphics card waits less.
- **The threads that prepare those lists are interrupted less** by the game's own threads on processors with up to 16 threads.
- **Adaptive LOD is steadier.** Detail comes back only when there is real headroom, so it no longer goes up and down all the time. It also counts both eyes of Native Stereo, so its target is right there too.
- **Adaptive Crowd & Traffic** (new, off by default): when Adaptive LOD is not enough, new pedestrians and cars are thinned in small steps, down to 70%, 50% or 30% of your own setting, and brought back slowly.

### Controls
- **Manual Reload, Shotgun Pump, Shots From Barrel, Weapon Recoil (Medium) and the new Body Model start on** in a new profile. v0.9.36 starts them off. Saved settings are kept.

### Fixes
- **Native Stereo with Deferred Command Lists:** details laid over surfaces could be erased in the right eye.
- A small Kerosene notification no longer covers the view with a black rectangle.

### Known limits
- Native Stereo renders two full views. On one test PC (RTX 5090, Ryzen 7 9800X3D) Hybrid 3x showed about 64 to 75 images per second on Ocean Drive, not a steady 80.
- If something looks different between the eyes in Native Stereo, set **Deferred Command Lists** to **Off** in the launcher and please report where.
- The **nonlinear** renderer is the one of v0.9.36, without the performance changes above.
- 9 weapons are calibrated. Adjust any other in **F10 > VR > Weapon Calibration**.

## Experimental VR controls

These controls come from [Rivas1985's LarpCity VR 0.9.340 beta](https://github.com/Rivas1985/larp-vr/tree/larpcity-vr-0.9.340). Both renderers include the same controls. Enable 6DoF motion controls before trying them.

### Weapons in your hands
- **Two-hand grip.** Hold the left trigger near the fore-end: the left hand takes the weapon's own support point and steers the barrel. Virtual Stock steadies the aim.
- **Manual reload.** Click the right stick to drop the magazine or open the weapon. Take a new load at your belt with the left trigger, push it in, and draw the slide if the chamber is empty.
  - **Revolvers:** all rounds together, or one by one (*Revolver Reload*).
  - **Pump shotguns:** shells one by one, and you work the pump after each shot (*Shotgun Pump*).
  - **Break-open shotguns:** lift the barrels with your left hand to close them.
- **Shots leave the barrel**, so you can aim with the iron sights. The red dot can be turned off (*Aim Dot*).
- **Recoil** in your hands, steadier with both (*Weapon Recoil*: Off, Light, Medium, Strong).
- **Finger poses** for 53 weapons.
- **Weapon calibration** (F10 > VR > Weapon Calibration): position and rotation per weapon, for each hand, saved in `weapon_calibration.ini`.
- **Weapons stay still in your hand** while you walk, and no longer stick to the view.

### Your body
- **Shoulders, elbows and forearms** hang on your chest instead of following the game's animation.
- **The torso leans and squats** under the headset, with the feet on the ground (*Body Model*).
- **Crouching for real** works with empty hands too.

### Hands
- **Knives and clubs:** hold the right trigger and swing. The game has no command to throw knives.
- **Both triggers with empty hands** make fists and no longer draw a weapon.

All options are in **F10 > VR** and start on in this fork. To go back to the old behaviour, turn off *Manual Reload*, *Shots From Barrel* and *Weapon Recoil*, and set *Body Model* to *Old Arms*.

### Known limits
- **Only a few weapons are calibrated so far** (9, among them the Duke 556, Kozlov KZ-59, Girardi ES9, Scorpio Akulus, Fortune & Son Gorse 425 and Shrewsbury Drifter). The others may sit a little off, with a finger through the weapon. **You can adjust any weapon yourself in the mod's menu:** hold it, open **F10 > VR > Weapon Calibration**, move it until it fits your hand and choose Save.
- The aim dot is exact at about 15 m and drifts a little at other distances.
- The **nonlinear** renderer has the same changes but has been tested less.
- Magazine and shell positions of some weapons were not checked in the headset.

### Also
- **RTX 50 (Blackwell):** automatic prebuilt ray-tracing compaction is off by default, as in VODKA v0.9.0 (#4149, #4322). `LARP_RT_COMPACT_PREBUILT=1` turns it back on.
- **Distant building windows no longer stay white or flash at night** (#3340; #4360 by `BUZZARDGTA`, design by `Obuk0`). `LARP_WINDOW_FENCE=0` turns the fix off.

## LarpCity VR 0.9.271 (beta, on larp-vr v0.9.27)

- **Kestrel Hybrid: car mirrors and cockpit no longer jump sideways.** With **Disable AFW in Vehicle** On (the default), anything in the car closer than 1.35 m (dashboard, pillars, rear-view and side mirrors) now comes from that eye's own last real view, turned with the head, the same bypass PureDark AFW uses. Projecting the other eye moved a mirror's reflection by the mirror's own disparity, so it alternated left and right every frame.
- **Kestrel Hybrid: distant trees, palms, wires and poles stay intact.** Their depth comes from a buffer coarser than the upscaled image, so pixels of one wire or leaf edge were shifted between the eyes by different whole pixels, which broke wires into dashes and left a flickering fringe around foliage. Where everything around a pixel shifts by under 2.5 px between the eyes, the other eye is now sampled with one smooth shift.
- **Kestrel Hybrid: edges of close-together structures (porch slats, railings, branches) no longer split off.** Where a silhouette crosses a pixel, it now takes the depth of the side whose color it shows, so edge pixels move with their own surface instead of the one behind.
- **F10 > VR Advanced > Kestrel debug view** (diagnosis): "Color paths" tints each Kestrel reconstruction path (red/blue = fringe/hole stretched from the side, magenta/cyan = from the eye's own last frame, green = far smooth shift, yellow = close-range own-eye bypass).
- **Kestrel Hybrid: no more halo ring around poles, balusters and leaves.** The background-fringe fill now only runs on the side of an object that opens into a hole; on the other side the object covers its own edge, and refilling valid background there drew a wobbling outline.
- **Kestrel Hybrid: holes behind close objects (balusters, poles, hands) are filled from the eye's own last real frame** whenever that frame shows the background right there, instead of stretching background from the side.
- **Kestrel Hybrid: the strip behind hands, balusters and leaves comes from that eye's own last real frame** at its real depth (or the nearest background beside a moving hand), instead of background stretched from the side, which flickered as a halo.
- **Kestrel Hybrid no longer freezes the game for ~20 s when selected:** its shaders compile in the background at start and are cached on disk.
- **Cutscenes and menus get DLSS FG in AFW/Hybrid + DLSS FG on cards with 20 GB or more.** v0.9.26 skipped it there to save the VRAM of a third DLSS-G feature, which 16 GB cards need. On 20 GB+ cards it fits, and cutscenes no longer run at a half or third of the refresh with repeated frames.

## New in v0.9.8

- Updated to VODKA v0.7.3 with matching replacement shaders.
- Added experimental Kestrel Hybrid with optional DLSS FG, camera motion prediction and motion-vector-assisted edge correction.
- Added **Disable AFW up close** under **F10 → VR Advanced** for PureDark modes.
- Distributed controller roll through both arm segments, improved tracking across player models and reduced bright specks in the Cheeky periphery.

See the [upgrade instructions and VR guide](VR-README.md) before updating from v0.9.7.

## Changes in 0.9.7

- **Experimental 6DoF Motion Controls** animate both arms in first person. Enable them under **F10 → VR**. Wrist Pitch adjusts hand orientation. Controller Aim (LT) remains a separate setting.
- **Held items** follow the wrist through movement and turns. The renderer refreshes the attachment if a newer pose arrives before the draw.
- **Stereo stability** improvements filter small eye spacing fluctuations to reduce unnecessary frame generation resets.
- **VR Advanced** adds adaptive LOD, HUD follow, pacing diagnostics and experimental hybrid edge fill. See the [VR guide](VR-README.md) for setup and [Kestrel Next](https://github.com/niansi12580/kestrel-next) credits.

## Changes in 0.9.6

- **Alternate Frame Warping** with native fallback, motion correction and separate per-eye DLSS frame generation. The original AFW-only mode remains available.
- **F9 performance display** counts complete pairs in Synced Stereo and measures distinct post-AFW submissions when interpolation is active.

- **Fix: the player crouched when you moved the controllers.** The motion "fist punch" pressed B on every fast hand movement, and B crouches on the default layout. The punch is removed; B now comes only from the controller's own B button.
- **Controller Aim (LT)** is available independently of skeletal tracking.
- **Fix: the first-person view slowly drifted a few degrees in yaw from the headset.** A thumb resting on a VR stick briefly counted as a stick turn, and the body's catch-up turn leaked into the view on those frames. Releasing LT also snapped the view to where the gun had turned. Stick turns now need a clear push (on at 30 %, off at 15 %), and the view stays where it was when you release LT.
- **Fix: zoomed cutscenes, an oversized pause menu, and HUD/subtitles outside the headset's view.** larp-vr v0.9.5 runs the ultrawide "any resolution" patches for the VR resolutions, which re-lay the UI and cutscene framing for the headset's aspect and render a larger frame than the headset shows. In VR the resolution goes to the game as asked again, without those patches, as it did up to LC VR 0.9.3 (and larp-vr v0.8.0). The full resolution is kept.
- **HUD centring down to 30 %, default 40 %.** F10 → VR → VR HUD Scale now goes down to 30 % (it stopped at 50 %), pulling the HUD, subtitles and F9 overlay further into the headset's sweet spot. The default is now 40 % (was 68 %).
- **FPS Lock (Refresh Divider)** (F10 → VR Adv, replaces FG Half-Refresh Lock). It locks the game's own frames to the headset's live refresh divided by 2 (default) or 3. The refresh is read from OpenXR at any rate: on a Quest 3, 72/80/90/96/100/120/144 Hz become 36/40/45/48/50/60/72 fps at 1/2, or 24/27/30/32/33/40/48 fps at 1/3. It works in every stereo mode, with or without the mod's frame generation, so it also suits ASW and external 3x frame generation such as OFXR Bridge. In True Stereo (Synced / AER) each game frame is one eye, as in LC VR 0.9.3; the F9 overlay shows the game's frames in every mode. The game's own Frame-rate cap (max 60) still applies on top.
- **Menu & Cutscene Screen** (F10 → VR, default 55°). The title's menus and cutscenes show on a floating screen of a fixed height (30–60°) instead of one sized from the game's FOV. That sizing first showed menus at the 95° gameplay FOV, too close and too big. `Follow Game FOV` keeps the old behaviour.
- **New: Aiming Eye** (F10 → VR, default `Right Eye`). In Depth 3D, first person, while you hold LT, one eye sees the game's own camera, so iron sights and red dots line up with the target, like aiming with your dominant eye. `Off` keeps both eyes symmetric. It has no effect in True Stereo (Synced / AER). *(Idea from VIVR.)*
- **New: VR Hand Markers** (F10 → VR, default `Off`; turn it on there). A small sphere is drawn at each tracked controller, plus a 15 cm pointer along the right hand's aim. While your hands move, each headset refresh is re-warped, so turn it off if it costs FPS. *(Idea from VIVR's PS VR2 Sense markers.)*

---


## Quick Start (Standalone — Only the Game Files Needed)

1. Start your PCVR runtime (**SteamVR**, **Virtual Desktop / VDXR**, **Meta/Oculus**, etc.) and connect your headset.
2. Download and extract **`larp-vr-v0.9.8-standalone-win64.zip`** from the [Releases](https://github.com/egaliTechnology/larp-vr/releases) page to any writable folder.
   - No separate LC/VODKA install is required.
   - No manual DLSS DLL downloads are required — all DLSS / DLSS-FG / DLSS-RR / DLSS-NR files are pre-bundled.
3. Double-click **`Launch-VR.cmd`** (or drag and drop your `Game` folder onto it).
   - On first launch, choose **Y** to download the separate PureDark plugin directly from GitHub. The installer verifies both SHA-256 checksums. You can also run **`Install-PureDark-AFW.cmd`** later. Without the plugin, native AFW runs without frame generation.
   - On first run, paste the path to your `Game` folder (or the game executable). It is saved automatically to `game_path.txt` and `%LOCALAPPDATA%\larp\game_path.txt` so future launches are 1-click.

*(For flat-screen play without VR, launch `larp.exe` directly without `LARP_VR=1`.)*

---

## Key Features

- **Updated to VODKA v0.7.3** — Radeon GPU support, background save handling, camera controls, sparse alias-pool & streamed texture heap compaction (huge VRAM relief for 8 GB GPUs), GPU compute BC texture detiling, FIFO async submission, aligned DLSS reflection tiles, and DX12 pipeline upgrades.
- **True Stereoscopic PCVR (OpenXR 1.0 + D3D12)** — **AER + PureDark AFW + DLSS FG (default)**, **Synced Sequential**, **Alternating Eye (AER)**, **Halo-Free Depth 3D**, and **Virtual Screen** modes with automatic live OpenXR headset IPD, cutscene letterbox removal, and a streamlined single `FOV` slider (auto 1:1 horizontal FOV).
- **Eye-Tracked Foveated Rendering**:
  - **CheekyFoveated DLSS** (including DLAA fovea + Preset M) — runs DLSS strictly on the eye-tracked foveal subrect with cached per-eye NGX features.
  - **Color-Safe Variable Rate Shading (VRS)** — skips integer Visibility Buffers and motion vectors so there are no shifting peripheral triangles.
  - **Post-Tonemap DLSS 5 Neural Rendering (DLSS-NR)** — runs on the display-referred, HUDless sRGB buffer for accurate colors, eye-tracked foveation, and sharp untouched UI.
- **Smooth VR DLSS Frame Generation & Half-Refresh Lock** — Per-eye GPU-fence-anchored pacing, normalized per-eye reprojected motion vectors in Synced Sequential Stereo, and OXFR-style **FG Half-Refresh Lock** synced to your headset's live OpenXR display period (`36→72` / `45→90` / `60→120`) for zero 3:2 pulldown judder.
- **VR Clean Ray Tracing & Anti-Ghosting** — Disables motion blur by default in VR, automatically applies a 4-frame RT reflection history length in True Stereo (preserving smooth water/glass reflections while cutting cross-eye trails and keeping GI shadows intact; tunable in `F10 → VR Adv`), adds **`VR Clean (RT GI + Refl, Raster Shadows)`** (bypassing all 35 RT shadow shaders), and uses a 0-triangle empty TLAS for clean **`RT Off`**.
- **Per-Eye DLSS-SR & Pass-1 Stereo RT Reuse** — Independent per-eye DLSS-SR temporal histories with motion-vector reprojection in Synced Sequential Stereo, plus Pass-1 RT GI/shadow/reflection reuse to stop stereo shadow jumping and boost Full RT performance.
- **OpenXR Controller Haptics & Configurable D-Pad Modifier** — Full stereo rumble forwarding to VR controllers (`F10 → VR → D-Pad Modifier` chooses between `Thumbrest`, `A + B Touch`, or `Both`).
- **HMD-Matched 1.08:1 Resolutions & Console Profile Toggle** — Dedicated 1.08:1 headset aspect-ratio ladder (default `2688×2496`), adaptive One-Euro micro-jitter smoothing, and `Xbox Series X / Series S` profile toggle.
- **VR Performance Overlay (`F9`) & Time of Day Toggle** — Translucent centered VR performance HUD (with accurate Frame Gen FPS), Morning/Afternoon/Evening/Night quick toggle, and persistent `F10 → VR` settings.

---

## Controls & Shortcuts

### Keyboard & Gamepad
| Action | Keyboard | Xbox / PlayStation (DualSense) |
|---|---|---|
| Open / Close **VR Settings Menu** | `F10` | `View + Menu` (`Create + Options`) or `LB + RB + View` |
| **Recenter** VR View | `F8` | `LB + RB + Y` (`L1 + R1 + Triangle`) |
| Toggle **First / Third Person** | `F7` | `F10 → VR → Camera Perspective` |
| Toggle **Performance Overlay** | `F9` | `F10 → VR → Performance Overlay` |

### VR Controllers (Quest/Touch, Index, WMR, Vive)
| VR Controller Input | Gamepad Mapping |
|---|---|
| **Left / Right Thumbstick** | Left Stick / Right Stick |
| **Left / Right Stick Click** | `L3` / `R3` |
| **Left / Right Trigger** | `LT` / `RT` (analog). When unarmed on foot with Motion Controls on, hold **RT** (or **both triggers `LT+RT`** for two-handed boxing without drawing a gun) and **swing briskly** to punch. Hold **LT alone** to loot / carry bodies. |
| **Left / Right Grip** | `LB` / `RB` (radial menus / cover — not fists) |
| **Right A / B** | `A` / `B` (`B` also performs standard button melee) |
| **Left X / Y** | `X` / `Y` |
| **Left Menu Button** (or **Left Grip + Right Grip + A**) | `MENU` (Pause / hold for Map — use Grips + A on Steam Link) |
| **Right Thumbrest (or capacitive A+B rest) + Left Stick** | **D-Pad** (Up / Down / Left / Right) |
| **Left Grip + Right Grip + X** | `VIEW` / **Toggle F10 VR Menu** |
| **Left Grip + Right Grip + Y** | **Recenter VR View** |
| **Right Controller on Map Screen** | **Laser Pointer** — point to aim, tap **RT** for waypoint, hold **RT + move** to pan, **Right Stick Y** to zoom |

---

## Building & Packaging from Source

Requires Rust (`rust-toolchain.toml`), Visual Studio Build Tools, and Windows SDK (`dxc.exe`).

```powershell
cargo build --release -p larp
powershell -NoProfile -ExecutionPolicy Bypass -File vr-package\Build-Standalone-Zip.ps1 -Version v0.9.8
```

See [VR-README.md](VR-README.md) for full details, logs, and drop-in update scripts.

---

## Credits
- **[larp-vr (`egaliTechnology/larp-vr`)](https://github.com/egaliTechnology/larp-vr)** — the standalone PCVR project (v0.9.5).
- **[VODKA (`skuza-oss/vodka`)](https://github.com/skuza-oss/vodka/releases/tag/v0.7.3)** & **[LC (`larp`)](https://github.com/LC/larp)** — Xbox Series → PC compatibility layer.
- **[VI-vr-port (`dariulone/VI-vr-port`)](https://git.gtahub.st/dariulone/VI-vr-port)** (GPL-3.0-or-later for the parts used) — skeleton layout and bone names used to find each weapon's grip points, the left hand's pose and grab limits in the two-hand grip, the finger poses of its 53 weapons, the title's ammunition, reload, firing and sound entry points, the body solver (shoulders, elbows, forearm twist, torso and knees, which it shares with the author's MIT-licensed [`dariulone/cyberpunk-vr-port`](https://github.com/dariulone/cyberpunk-vr-port)), how the title records which character carries a weapon, and the reference for the weapon handling work.
- **[VIVR (`thenayr/vivr`)](https://github.com/thenayr/vivr)** — Depth-based stereo warp architecture and VR design baseline; the aiming-eye and hand-marker ideas in 0.9.6. Thanks also to its forks: [zcoppola/vivr](https://github.com/zcoppola/vivr), [ytc44/vivr](https://github.com/ytc44/vivr), [shehbajdhillon/vivr](https://github.com/shehbajdhillon/vivr), [alxxqzz/vivr](https://github.com/alxxqzz/vivr), [Gaijin81/vivr](https://github.com/Gaijin81/vivr), [esp1esp1/vivr](https://github.com/esp1esp1/vivr), [mattymattmattmatt/VRVI](https://github.com/mattymattmattmatt/VRVI), [mtp-24/vivr](https://github.com/mtp-24/vivr), and [Joehoehoepi/vivr](https://github.com/Joehoehoepi/vivr).
- **[Rivas1985 (`Rivas1985/larp-vr`)](https://github.com/Rivas1985/larp-vr)** — Tunable **RT Stereo History Fix** and **RT Reflection History** (`F10 → VR Adv`) controls and startup reflection-history inspection.
- **[kagian2 (`kagian2/larp-vr`)](https://github.com/kagian2/larp-vr)** — Halo-free epipolar disocclusion search, 2×2 nearest-depth filtering, and adaptive footprint supersampling for Depth 3D stereo warp.
- Everyone who contributed pull requests, translations and bug reports to these projects, and the community behind LC's many forks.

---

## Em português

**LC VR 0.9.8** inclui as alterações de Rivas1985 e usa AER + PureDark AFW + DLSS FG por padrão em novos perfis do larp-vr (que já usa o VODKA v0.7.3). Em relação ao original, ele:

- remove o soco por movimento, que fazia o personagem se abaixar;
- faz a mira pelo controle funcionar só com LT, alinhada ao controle direito cerca de 0,1 s depois de apertar;
- corrige o desvio de alguns graus na visão em primeira pessoa;
- corrige o zoom das cutscenes, o menu de pausa gigante e o HUD e as legendas fora da tela do headset;
- permite reduzir a escala do HUD até 30% (padrão 40%);
- troca o FG Half-Refresh Lock por um limitador de FPS automático: 1/2 (padrão) ou 1/3 da frequência real do headset, em todos os modos, com ou sem frame generation;
- deixa menus e cutscenes numa tela flutuante de tamanho fixo (padrão 55°, ajustável no F10);
- adiciona o **Aiming Eye** (olho dominante na mira, no Depth 3D) e os **marcadores das mãos** (desligados por padrão, opção no F10).

Para atualizar uma pasta antiga, troque o `larp.exe` **e** a pasta `shader-replace` inteira.
