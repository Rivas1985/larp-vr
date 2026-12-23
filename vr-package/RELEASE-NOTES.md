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
