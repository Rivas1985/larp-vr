## LARP VR v0.9.35

Thanks to [Tigermaster](https://github.com/tig3rmast3r) for the gamepad aiming changes and [RaymondLuxuryYacht-RLY](https://github.com/RaymondLuxuryYacht-RLY) for the HUD and weapon wheel fixes. These changes apply to the **standard renderer**. The nonlinear renderer and launcher carry over from v0.9.34.

### Gamepad aiming

- **3D Aim HUD** places the HUD at the target depth when you aim on foot with LT in AFW or OSR, including with frame generation. The whole HUD moves with the reticle because they share a texture. If depth is unavailable, the usual HUD stays in place. [#40](https://github.com/egaliTechnology/larp-vr/pull/40)
- **Vehicle Head Aim** lets drivers and passengers aim by looking around while the three-bar vehicle reticle is visible. Holster the weapon to return to free look. The firing controls stay the same.
- For a physical gamepad, open **VR Settings** in the launcher, set **Motion Controls / Arm IK** to **Off** and uncheck **Controller Aim**. Both new options start on each session and can be switched independently in **F10 > VR**. If you use tracked controllers, you can keep your existing settings.

### HUD and menus

- Prompts and menus keep their proportions on near-square headset resolutions. Gameplay HUD scale no longer shrinks menus, the map or cutscenes. [#41](https://github.com/egaliTechnology/larp-vr/pull/41)
- The radial weapon wheel stays in stereo when held open. Gamepad aim correction pauses while the wheel is open. [#42](https://github.com/egaliTechnology/larp-vr/pull/42)

### Update or install

**Existing users** can close the game and select **Check Updates > Update to v0.9.35** in the launcher. It downloads and installs the complete package.

**New users** can extract the [full Windows ZIP](https://github.com/egaliTechnology/larp-vr/releases/download/v0.9.35/larp-vr-v0.9.35-standalone-win64.zip) to a writable folder, open **LarpVRLauncher.exe** and select their game folder. The separate launcher download contains only the launcher. Game files and the PureDark plugin are separate.

For PureDark AFW, choose **AER + Reconstruction** or **AER + Reconstruction + FrameGen**, then **AFW** under **Reconstruction Framework**. Use **Install AFW** if the plugin is missing. Select **DLSS FrameGen** for frame generation.

### Verification

Offline tests on an RTX 5080 covered stereo aim alignment, HUD proportions, AFW with DLSS frame generation, OSR and optical flow. The combined build still needs live headset testing, especially in passenger scenes and with different reticle shapes. Two existing resolution tests and four legacy shader-cache compatibility tests remain unresolved.

[Full changelog](https://github.com/egaliTechnology/larp-vr/compare/v0.9.34...v0.9.35) · [Nonlinear build instructions](https://github.com/egaliTechnology/larp-vr/blob/v0.9.35/vr-package/NONLINEAR.md)
