# LarpCity VR 0.9.3 — Standalone PCVR Mod (community fork of `larp-vr`)

A standalone PCVR (**OpenXR 1.0 + DirectX 12**) stereoscopic VR mod, built on **[VODKA (`skuza-oss/vodka`) v0.7.0](https://github.com/skuza-oss/vodka)** / **[LarpCity (`larp`)](https://github.com/larpcity/larp)**, forked from **[larp-vr (`egaliTechnology/larp-vr`)](https://github.com/egaliTechnology/larp-vr)** v0.9.1 and inspired by **[VIVR (`thenayr/vivr`)](https://github.com/thenayr/vivr)**.

This fork keeps everything from larp-vr v0.9.1 and moves it onto VODKA v0.7.0. It also fixes two v0.9.0 regressions (halved VR resolution and grainy, flickering RT shadows) and adds F10 options to tune the RT denoiser history in True Stereo.

> **No game files are included.** Supply your own game files (`Game` folder). Everything else — `larp.exe`, DirectX 12 Agility SDK, the NVIDIA-signed DLSS DLLs (SR, RR, FG, DLSS 5 NR), AMD FSR 3.1.6, and replacement shaders — is in the standalone release zip.

---

## Quick Start

1. Start your PCVR runtime (**SteamVR**, **Virtual Desktop / VDXR**, **Meta/Oculus**, etc.) and connect your headset.
2. Download **`larp-vr-v0.9.3-standalone-win64.zip`** from the [Releases](https://github.com/Rivas1985/larp-vr/releases) page and extract it to any writable folder.
3. Double-click **`Launch-VR.cmd`** (or drag and drop your `Game` folder onto it). The path is saved for 1-click launches afterwards.
4. **Updating from an older larp-vr / VODKA folder?** Replace `larp.exe` **and** the whole `shader-replace` folder (VODKA v0.7.0 changed many shaders). The first launch recompiles shaders and takes a while.

*(For flat-screen play, launch `larp.exe` directly without `LARP_VR=1`.)*

---

## What's new in LarpCity VR 0.9.3

- **Better Depth 3D edges.** Brings in larp-vr's halo-free disocclusion fill (from VIVR and kagian2/larp-vr). The gaps that open beside near objects are filled from the background behind them instead of a smeared copy of the edge. Depth reads take the nearest of 2x2 texels, so silhouettes no longer shimmer with TAA jitter, and dense areas get up to 4x4 supersampling.
- **Cutscene letterbox bars removed at any HUD scale** (from larp-vr).
- **New: Aiming Eye** (F10 → VR, default `Right Eye`). In Depth 3D, first person, while you hold LT to aim, one eye sees the game's own camera, so iron sights and red dots line up with the target, like aiming with your dominant eye. The view eases in and out over about 120 ms. `Off` keeps both eyes symmetric. *(Idea from VIVR.)*
- **New: VR Hand Markers** (F10 → VR, default `On`). A small sphere is drawn at each tracked controller, plus a short pointer along the right hand's aim, so you can see where your hands are when you aim with motion controls. *(Idea from VIVR's PS VR2 Sense markers.)*
- **Fix: the player crouched when you moved the controllers.** The old "fist punch" feature pressed B on every fast hand movement, and B crouches on the default layout. The punch is removed; B now comes only from the controller's own B button. The grips also need a firmer press now (engage at 0.80, release at 0.55; tune with `LARP_VR_GRIP_ON` / `LARP_VR_GRIP_OFF`).
- **Motion aim follows your hand (LT only).** With F10 → VR → Motion Controls on, aiming with the controller works only while LT is held. About 0.1 s after you press LT, the character's aim turns to where the right controller points and keeps following it. It no longer starts at the centre of the view, so the gun, the reticle and the hand markers line up.
- **Fix: the first-person view slowly drifted a few degrees in yaw from the headset.** A thumb resting on a VR stick briefly counted as a stick turn, and the body's catch-up turn leaked into the view on those frames. Releasing LT also snapped the view to where the gun had turned. Stick turns now need a clear push (with hysteresis), and the view stays where it was when you release LT.

## What changed from larp-vr v0.9.0 to LarpCity VR 0.9.2

### Base
- **VODKA v0.5.5 → v0.7.0.** Brings in upstream VODKA v0.6.x and v0.7.0: Radeon support, background saves, camera controls, a responsive startup input, aligned DLSS reflection tiles, Series S DLAA, an updated mip bias, the latewarp/Streamline DLSS search folders, SR prewarm alongside Ray Reconstruction, and the F9 overlay panel-scale slider.
- **All larp-vr v0.9.1 VR fixes included:**
  - All 8 `ScreenProbes_TraceRays` RTGI shaders are reused on Pass 1, which stops stereo GI shadows from jumping.
  - In VR Clean, an empty TLAS is bound for all 35 RT shadow shaders, including the temporal 1/2 to 1/8 RPP and Series S variants.
  - The texture detail from `settings.ini` / F10 is now respected.
- The larp-vr VR features carry over onto the new VODKA code: per-eye DLSS-SR, CheekyFoveated DLSS, the ~15.8 MP VR render cap, >4K VR backbuffer budgets, the VR controller pad and chord filter, the painted VR HUD / F9 overlay, and the F10 VR page.

### Fixes
- **VR resolution was halved in v0.9.0.** The headset output size from v0.8.0 is back:
  - the settings fallback no longer shrinks the output in VR;
  - the backbuffer budget accepts VR sizes, with a 3840×2160 UI plane;
  - custom VR resolutions are no longer treated as "unlisted".
- **Grainy, flickering RT shadows in v0.9.0.** The title's `denoiser_histories` patch is no longer forced in VR. The GI temporal denoiser stays intact by default. The full v0.9.0 patch set is still available with `LARP_TITLE_DENOISERS=histories`.

### New F10 → VR options (restart to apply; True Stereo AER / Synced only)
- **RT Stereo History Fix** — `Off` / `Reflections Only` (default) / `Reflections + GI`. `Reflections + GI` is the v0.9.0 behaviour and gives grainy shadows.
- **RT Reflection History** — how many frames the RT reflection denoiser accumulates: `Game Default` / `1` / `2` / `3` / `4` (default) / `6` / `8`. Fewer frames give less cross-eye ghosting and more noise. The game's own value is printed in the startup console.

Depth 3D and Mono keep the title's denoiser histories untouched.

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
| **Left / Right Trigger** | `LT` / `RT` (analog) |
| **Left / Right Grip** | `LB` / `RB` |
| **Right A / B** | `A` / `B` |
| **Left X / Y** | `X` / `Y` |
| **Left Menu Button** | `MENU` (Pause) |
| **Right Thumbrest (or capacitive A+B rest) + Left Stick** | **D-Pad** (Up / Down / Left / Right) |
| **Left Grip + Right Grip + X** | `VIEW` / **Toggle F10 VR Menu** |
| **Left Grip + Right Grip + Y** | **Recenter VR View** |

---

## Building from Source

Requires Rust (`rust-toolchain.toml`), Visual Studio Build Tools (C++ workload), and the Windows SDK (`dxc.exe`).

```powershell
cargo build --release -p larp
powershell -NoProfile -ExecutionPolicy Bypass -File vr-package\Build-Standalone-Zip.ps1 -Version v0.9.3
```

The build produces `target\release\larp.exe` and `target\shader-replace`. See [VR-README.md](VR-README.md) for logs, settings, and drop-in update scripts.

The source is GPL-3.0, as are all the projects it is built on.

---

## Credits & Thanks

This project exists thanks to the work of everyone in this lineage and to the people who fork, test, and share fixes for it.

- **[larp-vr (`egaliTechnology/larp-vr`)](https://github.com/egaliTechnology/larp-vr)** — the original standalone PCVR mod this fork is based on: OpenXR + D3D12 stereo, foveated DLSS, VR controllers, and the F10 VR menu.
- **[VODKA (`skuza-oss/vodka`)](https://github.com/skuza-oss/vodka)** by skuza — the high-performance D3D12 Xbox Series → PC compatibility layer and launcher (v0.7.0 here).
- **[LarpCity (`larpcity/larp`)](https://github.com/larpcity/larp)** — the original GPL-3.0 compatibility layer, and the community behind its more than one thousand forks.
- **[kagian2/larp-vr](https://github.com/kagian2/larp-vr)** — a head-tracked VR larp fork whose epipolar Depth 3D gap-fill method is used here.
- **[VIVR (`thenayr/vivr`)](https://github.com/thenayr/vivr)** by thenayr — the depth-based stereo warp architecture and VR design baseline. Thanks also to its forks: [zcoppola/vivr](https://github.com/zcoppola/vivr), [ytc44/vivr](https://github.com/ytc44/vivr), [shehbajdhillon/vivr](https://github.com/shehbajdhillon/vivr), [alxxqzz/vivr](https://github.com/alxxqzz/vivr), [Gaijin81/vivr](https://github.com/Gaijin81/vivr), [esp1esp1/vivr](https://github.com/esp1esp1/vivr), [mattymattmattmatt/VRVI](https://github.com/mattymattmattmatt/VRVI), [mtp-24/vivr](https://github.com/mtp-24/vivr), and [Joehoehoepi/vivr](https://github.com/Joehoehoepi/vivr).
- Everyone who contributed upstream pull requests, translations, and bug reports to these projects.

---

## Em português

**LarpCity VR 0.9.3** é um fork do larp-vr v0.9.1 levado para o VODKA v0.7.0. Ele corrige dois problemas da v0.9.0:

- a resolução do VR caía pela metade;
- as sombras do ray tracing ficavam granuladas e piscando.

Também adiciona ao menu **F10 → VR** as opções **RT Stereo History Fix** e **RT Reflection History** (1, 2, 3, 4, 6 ou 8 quadros). A 0.9.3 melhora as bordas do Depth 3D e acrescenta o **Aiming Eye** (o olho dominante vê a mira alinhada ao mirar) e os **marcadores das mãos**. Também remove o soco por movimento, que fazia o personagem se abaixar, sincroniza a mira do personagem com o controle direito ao segurar LT e corrige o desvio de alguns graus na visão em primeira pessoa. Para atualizar uma pasta antiga, troque o `larp.exe` **e** a pasta `shader-replace` inteira.
