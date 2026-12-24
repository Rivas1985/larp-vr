## LARP VR v0.9.34

Thanks to [Rivas1985](https://github.com/Rivas1985/larp-vr/tree/larpcity-vr-0.9.340) for the LarpCity VR 0.9.340 beta controls and rendering fixes and [dariulone](https://git.gtahub.st/dariulone/VI-vr-port) for the weapon handling reference.

### Motion controls

Open **Controls** in the launcher or **F10 > VR** in game. Select **On (Built-in IK)** and play in first person. Two-handed grip works by default. Hold the left trigger near the fore-end or choose **Automatic** to grab by proximity.

- **Grip and body** — Two-Hand Grip, Virtual Stock, Weapon Sync, Weapon Hand Poses and Body Model.
- **Aiming and recoil** — Aim Dot, Shots From Barrel and Weapon Recoil.
- **Reloading** — Manual Reload, Revolver Reload and Shotgun Pump. With manual reload enabled, click the right stick to start and use the left trigger at your belt to grab ammunition.
- **Weapon Calibration** — Choose a saved model ID in the launcher to adjust position and rotation for the weapon and support hand. Close the game before saving there. For live adjustment or a new profile, hold the weapon and open **F10 > VR > Weapon Calibration**. Both renderers share the saved file. There are 53 hand poses and nine starter calibrations.

### Rendering and launcher

- Both renderers include the distant window fix and the safer RTX 50 ray tracing default.
- Selected [VODKA v0.9.2](https://git.gtahub.st/skuza/vodka/releases/tag/v0.9.2) changes improve GPU readback synchronization, retry delays under memory pressure, pipeline cache reuse and diagnostics. Hitch logs separate frame generation from OpenXR submission and frame end.
- Choose the DLSS Ray Reconstruction preset independently of Super Resolution. The launcher remembers custom graphics settings when entering the PS5 Pro preset and checks downloaded update sizes and SHA-256 digests before extraction.

### Update or install

**Already using LARP VR?** Close the game, open **LarpVRLauncher.exe**, choose **Check Updates**, then **Update to v0.9.34**. If you already have v0.9.34, choose **Reinstall v0.9.34** to get the Controls tab. The launcher downloads and installs the full package.

**New installation** — Extract the entire [standalone ZIP](https://github.com/egaliTechnology/larp-vr/releases/download/v0.9.34/larp-vr-v0.9.34-standalone-win64.zip) to a writable folder, open **LarpVRLauncher.exe**, and select your game folder. The separate launcher download alone does not contain the renderers. Game files and the PureDark plugin are not included.

For **PureDark AFW**, select **AER + Reconstruction** or **AER + Reconstruction + FrameGen**, then choose **AFW** under **Reconstruction Framework**. Select **DLSS FrameGen** for frame generation. Use **Install AFW** if the plugin is missing.

### Testing and limitations

All 22 launcher tests passed, including settings synchronization and calibration editing. Offline checks covered both renderers, controller logic, GPU readback, OSR, AFW with DLSS Frame Generation and six nonlinear layouts at 3840 × 3552. Live headset alignment, weapon fit and reload gestures still need in-game testing. The standard renderer retains a known issue in a synthetic Cheeky HDR test where a thin bright line loses intensity. The nonlinear renderer passed that test.

[Full changelog](https://github.com/egaliTechnology/larp-vr/compare/v0.9.33...v0.9.34) · [Nonlinear build instructions](https://github.com/egaliTechnology/larp-vr/blob/v0.9.34/vr-package/NONLINEAR.md)
