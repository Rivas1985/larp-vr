# Renderer integration checks after v0.9.32

## Headset checks

- With geometric stereo enabled, line up a nearby vertical edge with a distant object. Tilt toward either shoulder, pause, then return upright. Check vertical alignment, the reticle and hand tracking. Repeat with generated frames, after recentering, and in nonlinear mode. Mono and depth stereo still apply roll in the display warp.
- With OSR, look past a thin post or fence and turn slowly. Check for bright streaks and trailing silhouettes on moving characters. Move the controllers nearby and compare on foot and in a vehicle.
- Check local shadows at night for square dark tiles. This targets tile reduction and synchronization. Shadows that move with the headset may have a separate projection issue.
- Under **Graphics & Advanced** in the launcher, enable **Hair Synchronization**. Compare the same scene using **F10 → VR Adv → Hair Synchronization**. Check that the choice persists on relaunch in both renderers. It affects future color uploads and leaves strand geometry unchanged.
- Existing slow-frame log entries include `created_dlss_sr`, `created_dlss_rr` and `created_framegen`. They report events during the interval without attributing causation. The existing `LARP_HITCH_MS` threshold applies.

## Sources

- [Tigermaster's eye roll correction](https://github.com/egaliTechnology/larp-vr/pull/38) and [OSR edge and nearby motion changes](https://github.com/egaliTechnology/larp-vr/pull/39). Rebuild the OSR provider from the included source and keep RealVR.ini alongside it for submission tests.
- [VODKA v0.9.1](https://git.gtahub.st/skuza/vodka/releases/tag/v0.9.1), b97d1a9. Frame generation buffer retirement outside the pool lock, expired buffer tracking cleanup, texture arena recheck and five local shadow shader corrections with regression tests. Credits include HabibX34, Ibn-batutta and hodenbaer.
- [Leila v2.2](https://github.com/tshadofr/Leila/tree/8c58ecf/Engine/Source/Graphics/src), GPL-3.0. Adapted hair table capture and feature creation diagnostics.
