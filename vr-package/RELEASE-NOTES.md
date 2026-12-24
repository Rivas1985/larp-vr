## Local preview based on v0.9.33

Thanks to [Rivas1985](https://github.com/Rivas1985/larp-vr/tree/larpcity-vr-0.9.340) for the LarpCity VR 0.9.340 beta integration and [dariulone](https://git.gtahub.st/dariulone/VI-vr-port) for the weapon handling reference.

- In **F10 > VR**, try two-handed grips by holding the left trigger near the front of a weapon. Virtual stock, manual reload, shotgun pumping, recoil, barrel-directed shots and the new body model are optional. With manual reload enabled, click the right stick to start and use the left trigger at your belt to grab ammunition.
- Weapon Sync and finger poses start on. There are 53 weapon poses and nine starter calibrations. Use **F10 > VR > Weapon Calibration** with the weapon in hand and save to share adjustments across both renderers. Check sight alignment at different distances.
- Both renderers include the distant window fix and the safer RTX 50 ray tracing default.
- Selected [VODKA v0.9.2](https://git.gtahub.st/skuza/vodka/releases/tag/v0.9.2) changes improve GPU readback synchronization, retry delays under memory pressure, pipeline cache reuse and diagnostics. Hitch logs separate frame generation from OpenXR submission and frame end.
- Choose the DLSS Ray Reconstruction preset independently of Super Resolution. The launcher remembers custom graphics settings when entering the PS5 Pro preset and checks downloaded update sizes and SHA-256 digests before extraction.

### Previous release

## LARP VR v0.9.33

Thanks to **Tigermaster (@tig3rmast3r)** for the headset roll and OSR improvements in [#38](https://github.com/egaliTechnology/larp-vr/pull/38) and [#39](https://github.com/egaliTechnology/larp-vr/pull/39).

### Stereo and OSR

- **Headset tilt** now rotates the line between the eyes in geometric stereo. This helps nearby objects stay aligned when you tilt your head toward either shoulder. Both the standard and nonlinear renderers include the change.
- **OSR** checks motion on both sides of thin depth edges to reduce bright streaks around fences and poles. When suitable motion data is available, it also handles nearby scenery and tracked hands moving independently outside vehicles.

### Shadows, memory and diagnostics

- Five local shadow shaders now coordinate work across the full tile to address dark square artifacts.
- The renderer discards expired buffer records, rechecks available texture upload space after an allocation failure and releases replaced frame generation buffers outside the pool lock.
- Slow-frame logs now flag whether DLSS Super Resolution, Ray Reconstruction or frame generation resources were created during the interval.

### Optional hair color fix

For intermittent hair color flashes, enable **Hair Synchronization** in the launcher under **Graphics & Advanced** and click **Save Settings**, or switch it during play under **F10 → VR Adv**. It applies to new hair color uploads immediately and saves your preference for both renderers. The default is off. This option does not reposition hair geometry.

These changes draw on [VODKA v0.9.1](https://git.gtahub.st/skuza/vodka/releases/tag/v0.9.1) and [Leila v2.2](https://github.com/tshadofr/Leila/tree/8c58ecf). See [renderer checks and credits](https://github.com/egaliTechnology/larp-vr/blob/3091e303c3d76e4e8d3db08e8c79428d66b48eea/vr-package/Renderer-checks.md).

### Install or update on Windows

Before updating, back up any customized `bindings.ini` and `RealVR.ini` files and restore them afterward as needed.

#### Update through the launcher
Close the game, open **LarpVRLauncher.exe** and go to **Play & Updates → Check Updates**. Select **Update to v0.9.33** or **Reinstall v0.9.33** if you’re already on the latest version. The launcher downloads and installs the full package for you.

#### New installation or manual update
Download **larp-vr-v0.9.33-standalone-win64.zip** and extract the entire archive with the game and launcher closed. Open **LarpVRLauncher.exe**, select your game folder and launch VR.

For **PureDark AFW**, choose **AER + Reconstruction** or **AER + Reconstruction + FrameGen**, then select **AFW** under **Reconstruction Framework**. Choose **DLSS FrameGen** for frame generation. Use **Install AFW** if the separate plugin is missing.

### Verification

Offline tests covered stereo geometry, both OSR submission paths, AFW with DLSS Frame Generation, OFA, Hybrid and six nonlinear sampling layouts at 3840 × 3552. Live headset alignment and the visual results in game still need verification.

[Updated renderer and launcher source](https://github.com/egaliTechnology/larp-vr/tree/3091e303c3d76e4e8d3db08e8c79428d66b48eea) · [Full changelog](https://github.com/egaliTechnology/larp-vr/compare/v0.9.32...3091e303c3d76e4e8d3db08e8c79428d66b48eea) · [Nonlinear build instructions](https://github.com/egaliTechnology/larp-vr/blob/3091e303c3d76e4e8d3db08e8c79428d66b48eea/vr-package/NONLINEAR.md)
