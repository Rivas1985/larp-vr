## LARP VR v0.9.31

**Special thanks to Tigermaster (@tig3rmast3r)** for Alternate AER, OSR improvements, DLSS motion recovery, dashboard stabilization and the new scene controls (#30–#34). Thanks to **@McFredward** for Steam Frame controller support and the D-pad changes (#36).

## What to try

- **Alternate AER (OFXR)** is a new standard-renderer option. Under **AER Output**, choose **OFA 1x**, **OFA 2x**, **Hybrid 1x** or **Hybrid 2x**. OFA uses NVIDIA Optical Flow. Hybrid adds game motion vectors when available. Both support 25% and 50% flow resolution on compatible hardware. This mode handles its own interpolation and bypasses AFW, OSR and DLSS Frame Generation.
- **OSR** improves handling of moving silhouettes, head rotation and cockpit edges.
- **F10 → VR → AER motion recovery** can restore same-eye motion on moving surfaces with DLSS Super Resolution. **DLSS cabin motion** targets dashboard movement while steering. Both start off for existing AFW and OSR profiles. Alternate AER uses the cabin correction automatically.
- **F10 → HDR & FX** adds scene effects, vignette, weather, rain and filter controls. Default follows the existing settings. Restart after first enabling a No filter group. Subsequent filter adjustments work live while the feature is active. These controls adapt work from [FUNK](https://github.com/funkyraptorzz/funk-larp).
- **Steam Frame controllers** gain native OpenXR bindings when the runtime exposes the profile. Under **F10 → VR → D-Pad Modifier**, choose **Off (Physical D-Pad)** for a dedicated pad or **Thumbrest (Idle Right Stick)** to avoid touch shortcuts while turning. Existing touch choices remain available.

## Nonlinear AFW + DLSS FG

Both executables are included. Select **Nonlinear AFW + DLSS FG** in the launcher and restart the game to apply changes. The experimental renderer requires DLSS, a Cheeky region of 20–85%, VRS off and the regular Foveal Render Scale off.

- **Nonlinear Center Supersampling** offers 100% (default), 125%, 150% and 175%. It raises the center input resolution up to the output and rendering limits. Higher settings can cost more GPU time.
- **Nonlinear Outer Density** controls peripheral sampling. For quarter-density edges, choose **Extreme**, **Columns** and a Cheeky region of at least 35%. Other layouts or smaller regions use half density with Extreme.
- Updated lighting shaders follow the projection and gaze position. Changes to hair visibility and reduced-resolution rendering address alignment during movement. Some lighting and hair artifacts may remain.

## Where to find PureDark AFW

| Previous mode | Stereo Projection Mode | Reconstruction Framework | Frame Generation |
| --- | --- | --- | --- |
| AER + PureDark AFW | AER + Reconstruction | AFW | Off |
| AER + PureDark AFW + DLSS FG | AER + Reconstruction + FrameGen | AFW | DLSS FrameGen |

Use **Install AFW** in the launcher for the separate PureDark plugin. **AFW ✓** means it is installed. OSR is included in the full download.

## Install or update

Download **larp-vr-v0.9.31-standalone-win64.zip**, extract the entire archive and open **LarpVRLauncher.exe**. Select your own Game folder. For a manual update, close the game and launcher, back up custom bindings.ini and RealVR.ini files, and extract the full ZIP over the existing installation. Keep your saves, shader cache, mods and PureDark plugin. The launcher download alone does not update the renderers or providers.

[Full changelog](https://github.com/egaliTechnology/larp-vr/compare/v0.9.30...v0.9.31) · [Nonlinear build instructions](https://github.com/egaliTechnology/larp-vr/blob/v0.9.31/vr-package/NONLINEAR.md)
