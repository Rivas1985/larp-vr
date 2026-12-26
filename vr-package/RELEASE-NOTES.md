## LarpCity VR 0.9.360

**LarpCity VR 0.9.360 (beta)** is a community fork of [larp-vr](https://github.com/egaliTechnology/larp-vr) **v0.9.36**. It keeps everything of v0.9.36, with [Tigermaster's](https://github.com/tig3rmast3r) Native Stereo, plus the performance work and defaults of this fork.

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

### Install
1. Close the game and the launcher.
2. Extract the ZIP into a new folder, or over your installation. Keep your saves, `bindings.ini` and `weapon_calibration.ini`.
3. Open **LarpVRLauncher.exe**, choose your game folder and start VR.

**Do not use *Update* in the launcher** if you want to stay on this fork: it installs the original larp-vr.

PureDark's AFW plugin is not included. Use **Install-PureDark-AFW.cmd** if you want it. No game files are included.

### Credits
- [larp-vr (egaliTechnology)](https://github.com/egaliTechnology/larp-vr), the base mod, with [VODKA](https://github.com/skuza-oss/vodka) and [LC](https://github.com/LC/larp).
- [Tigermaster (`tig3rmast3r`)](https://github.com/tig3rmast3r): [Native Stereo and Hybrid output](https://github.com/egaliTechnology/larp-vr/pull/44) and the [launcher's CPU controls](https://github.com/egaliTechnology/larp-vr/pull/45).
- [VI-vr-port (dariulone)](https://git.gtahub.st/dariulone/VI-vr-port) (GPL-3.0-or-later): the render replay Native Stereo is based on, finger poses, skeleton data and the game's ammunition, reload and firing entry points. [cyberpunk-vr-port (dariulone)](https://github.com/dariulone/cyberpunk-vr-port) (MIT): the body solver.
- [Kestrel Next (niansi12580)](https://github.com/niansi12580/kestrel-next) (GPL-3.0-or-later): arm tracking groundwork.

The source is GPL-3.0, on the branch `larpcity-vr-0.9.360`. The nonlinear renderer is [the one of v0.9.36](https://github.com/egaliTechnology/larp-vr/blob/v0.9.36/vr-package/NONLINEAR.md). This fork is developed with AI assistance.
