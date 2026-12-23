## LARP VR v0.9.32

Thanks to **Tigermaster (@tig3rmast3r)** for Alternate AER, OSR improvements, motion recovery and scene controls, and to the [VODKA v0.9.0 contributors](https://github.com/skuza-oss/vodka/releases/tag/v0.9.0) for the optimizations adapted in this release, including @akaydesu for AVX2 scanning and @Davery239 for reducing diagnostics overhead.

### Redesigned in-game settings

Press **F10** to open the updated menu in either renderer. Smoother text, an underlined active tab and a brighter selected row make it easier to see where you are. Status badges distinguish settings that apply immediately from those that require a restart. The layout keeps the existing controller navigation, shortcuts and slider positions.

### Less CPU work during rendering

- Both renderers use AVX2 to scan for changed memory ranges when available, with a scalar fallback.
- The renderer calculates reusable draw and dispatch flags when building a pipeline. Decisions that depend on the current VR mode still happen at draw time.
- Descriptor prefetching brings upcoming GPU resource information into the CPU cache earlier. Set `LARP_STAND_PREFETCH=0` before launch to disable it for comparison.
- Release builds skip a texture lookup used only for diagnostics.

These are selected changes from VODKA v0.9.0. OpenXR timing, frame generation scheduling and rendering mode defaults are unchanged. The memory scan was faster in isolated tests. In-game FPS gains have not been measured.

### Install or update

Download **larp-vr-v0.9.32-standalone-win64.zip** for the full Windows installation, including the launcher, standard renderer, nonlinear renderer and runtime files. The launcher alone does not include the new menu or optimizations.

1. Close the game and launcher. Back up any customized `bindings.ini` and `RealVR.ini` files.
2. Extract the entire ZIP into a new folder or over your existing installation. Restore custom bindings and configuration as needed. Keep your saves and shader cache.
3. Open **LarpVRLauncher.exe**, select your game folder and launch VR.

**PureDark AFW** is available under **AER + Reconstruction** or **AER + Reconstruction + FrameGen**. Select **AFW** under **Reconstruction Framework** and choose **DLSS FrameGen** if desired. Use **Install AFW** for the separate plugin if it is missing.

### Testing

Offline checks covered F10 at three scales, controller navigation, AFW with DLSS Frame Generation, OSR, OFA, Hybrid and six nonlinear sampling layouts at 3840 × 3552. Live headset motion and frame pacing still need verification.

[Full changelog](https://github.com/egaliTechnology/larp-vr/compare/v0.9.31...v0.9.32) · [Nonlinear build instructions](https://github.com/egaliTechnology/larp-vr/blob/v0.9.32/vr-package/NONLINEAR.md)
