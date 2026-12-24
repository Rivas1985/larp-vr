# Nonlinear AFW + DLSS FG

Choose this experimental mode in the launcher. Changes apply on restart. Use DLSS with Cheeky enabled (20–85%), VRS off and the regular Foveal Render Scale off. Install the PureDark plugin separately.

**Center Supersampling** scales the input relative to the DLSS preset and projection layout, with 100% retaining the previous sizing. At 125%, 150% or 175% the renderer selects aligned dimensions up to output resolution and its render budget. Presets can converge on the same dimensions near the limit. Check the CheekyFoveated DLSS line in the VR log for actual center input and output.

**Outer Density** changes peripheral sampling relative to the center. Columns compresses horizontally. The 2D grid compresses both axes. Extreme uses quarter density in Columns with a region of at least 35%, otherwise half. Gaze shifts the center when OpenXR supplies valid tracking. The updated MR02 shaders use the current projection for camera rays and retain packed coordinates for texture access.

## Rebuilding the separate renderer

The standard renderer and launcher build from the main release tag. For the nonlinear executable use a separate clean checkout of commit [e74fdc0](https://github.com/egaliTechnology/larp-vr/commit/e74fdc04ff5bd6bc7274f9da48b973105c8af1d2) with the [nonlinear source patch](https://github.com/egaliTechnology/larp-vr/releases/download/v0.9.34/larp-vr-v0.9.34-nonlinear-source.patch) from this release. Use the repository Windows build prerequisites and ensure the DirectX Shader Compiler is on PATH.

```powershell
git apply --check ../larp-vr-v0.9.34-nonlinear-source.patch
git apply ../larp-vr-v0.9.34-nonlinear-source.patch
cargo --config 'profile.lab.inherits="release"' --config 'profile.lab.lto=false' --config 'profile.lab.codegen-units=16' --config 'profile.lab.incremental=true' --config 'profile.lab.debug=0' build --profile lab --locked --bin larp
```

Use the released nonlinear folder for the matching runtime assets. The lighting generator in the patched checkout under tools/mr-lighting requires corresponding original shader inputs to regenerate the lighting variants. The release includes the compiled variants and matching keys.

For packaging, pass the verified v0.9.34 standalone ZIP to the standard checkout's Build-Standalone-Zip.ps1 as `-NonlinearPackage`. To supply a newer matched runtime, also pass `-NonlinearBuild` pointing to a folder containing larp.exe and lights. Only the executable and matched lighting files are copied from that folder. The launcher and standard runtime build separately.
