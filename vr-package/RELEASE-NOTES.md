## LARP VR v0.9.36

Thanks to [Tigermaster (@tig3rmast3r)](https://github.com/tig3rmast3r) for [Native Stereo and Hybrid output](https://github.com/egaliTechnology/larp-vr/pull/44) and [launcher CPU controls](https://github.com/egaliTechnology/larp-vr/pull/45). The stereo replay adapts work from [dariulone’s VI-vr-port](https://git.gtahub.st/dariulone/VI-vr-port/commit/824b02ddb6b534d40e3097c06b2c77da2eb08f81).

### Native Stereo (Dual Pass)

Both eyes render the same game update, so moving objects are sampled at the same point in time. This mode uses separate lighting and reflection histories for each eye, adjusts shadows and decals for the eye position, and shares the planar mirror. Rendering two full views can increase GPU load.

1. Under **VR Settings > Stereo Projection Mode**, choose **Native Stereo (Dual Pass)**. Start with **Native 1x** for real stereo pairs.
2. For interpolated pairs, try **Hybrid 2x**, **3x** or **4x**. The 25% and 50% choices set the optical flow input resolution. The updated OFA provider is included in the full package.
3. You can also switch in **F10 > VR**. Restart if prompted. Native enables per-eye lighting and disables deferred command lists. The launcher remembers your previous AER lighting preference, including when switching back through F10.

The new mode is optional. Your existing rendering choice stays selected. The nonlinear renderer is unchanged.

### CPU and launcher improvements

- Under **Graphics & Advanced**, use **CPU cores** to select Fast or Full on the standard renderer. Fast favors performance cores. Full allows efficiency cores as well. **Render workers** offers Auto or 5–8 workers. Start with Fast and Auto.
- Inspired by [Larp More Better v0.9.0](https://github.com/larp-more-better/larp-more-better/releases/tag/v0.9.0), the fallback FPS limiter uses a high-resolution timer and reduces its default busy-wait window from 2 ms to 0.75 ms. Headset-driven pacing is unchanged.
- The updated launcher can retry an interrupted transfer twice during the same download. It checks the returned byte range and verifies the complete archive size and SHA-256 digest before installation.

### Update or install

**Existing users** can close the game and select **Check Updates > Update to v0.9.36** in the launcher. This installs the complete package.

**New users** can extract the [full Windows ZIP](https://github.com/egaliTechnology/larp-vr/releases/download/v0.9.36/larp-vr-v0.9.36-standalone-win64.zip) to a writable folder, open **LarpVRLauncher.exe** and select their game folder. The separate launcher download contains only the launcher. Game files and the PureDark plugin are separate.

For PureDark AFW, choose **AER + Reconstruction** or **AER + Reconstruction + FrameGen**, then **AFW** under **Reconstruction Framework**. Use **Install AFW** if the plugin is missing. Select **DLSS FrameGen** for frame generation.

### Verification

Offline checks on an RTX 5080 covered both eyes at 1x–4x, both optical flow resolutions, queue synchronization, visibility, stereo HUD projection, AFW with DLSS frame generation and OSR. The combined build still needs live headset and AMD testing. Two existing resolution tests and four legacy shader-cache checks remain unresolved.

[Full changelog](https://github.com/egaliTechnology/larp-vr/compare/v0.9.35...v0.9.36) · [Nonlinear build instructions](https://github.com/egaliTechnology/larp-vr/blob/v0.9.36/vr-package/NONLINEAR.md)
