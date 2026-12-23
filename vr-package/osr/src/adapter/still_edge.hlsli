float4 current_history_transform(float4 p, uint first);
bool history_ray_unchanged(float2 ndc, float z);

// A tracked third-person character can look camera-locked even after its
// silhouette has moved. Project the *candidate* (not the background) into
// the current real eye. Only a clear view of a farther surface disproves it.
// Leave genuinely near hands/weapons, occluded rays and missing data alone.
bool larp_departed_foreground(float2 ndc, float z, float2 offset, bool stereo, out float2 donor) {
    bool departed = false;
    donor = 0;
    [unroll] do {
        const bool free_near = larp_free_near(z);
        if (!(z > SkyDepth && (z < LockedDepth || free_near)) || !original_is_adjacent()) break;
        if (!free_near && history_ray_unchanged(ndc,z) && length(offset) <= 1) break;
        const float4 q = mul(float4(ndc,z,1), BackwardSource);
        if (!all(isfinite(q)) || q.w <= 1e-8) break;
        const float2 p = (q.xy/q.w * float2(.5,-.5) + .5) * DepthSize - SourceDejitter;
        const float cutoff = (q.z/q.w) / EdgeRatio - FarDepth;
        if (cutoff <= SkyDepth || any(p < 1.5) || any(p >= float2(DepthSize)-1.5)) break;
        // Prefer a real stereo hit over a contradicted 2x2 history sample.
        // Before opening a new hole require an extra texel of clearance.
        const float2 uv = (floor(p - .5) + 1) / float2(DepthSize);
        const float4 center = SourceDepth.GatherRed(LinearClamp,uv);
        if (!all(center > 0 && center < cutoff)) break;
        if (stereo) { departed = true; break; }
        const float4 a = SourceDepth.GatherRed(LinearClamp,uv,int2(-1,-1));
        const float4 b = SourceDepth.GatherRed(LinearClamp,uv,int2( 1,-1));
        const float4 c = SourceDepth.GatherRed(LinearClamp,uv,int2(-1, 1));
        const float4 d = SourceDepth.GatherRed(LinearClamp,uv,int2( 1, 1));
        const bool clear = all(a > 0 && a < cutoff) && all(b > 0 && b < cutoff) &&
                           all(c > 0 && c < cutoff) && all(d > 0 && d < cutoff);
        departed = clear;
        const float4 hi = max(max(a,b),max(c,d));
        const float4 lo = min(min(a,b),min(c,d));
        if (clear && max(max(hi.x,hi.y),max(hi.z,hi.w)) <=
                        min(min(lo.x,lo.y),min(lo.z,lo.w)) * EdgeRatio + FarDepth)
            donor = q.xy/q.w * float2(.5,-.5) + .5;
    } while (false);
    return departed;
}

// The stereo splat can cover one extra colour column before the same
// edge reaches the destination depth grid. Retain the old eye's actual
// pixel only when both depths and the measured N1 land on that same pixel.
bool larp_static_seam(float2 src, float z, float2 dst, float2 ndc, float2 donor, float old_z) {
    bool still = false;
    [unroll] do {
        const uint required = 256u | 512u | 262144u;
        if ((Flags & required) != required || (Flags & (4096u|8192u)) != 0 ||
            !original_is_adjacent() || SceneState[uint2(4,0)] == 0) break;
#ifdef XRFG_LARP_CABIN
        if ((Flags & CabinFlag) != 0) break;
#endif
        const float2 scale = float2(ColorSize)/DepthSize;
        const float2 pixel = floor(dst*scale);
        if (any(floor(donor*scale)!=pixel)) break;
        const float4 bg = mul(float4(ndc,old_z,1),BackwardHistory);
        const float4 fg = mul(float4(ndc,z,1),BackwardHistory);
        if (bg.w<=1e-8 || fg.w<=1e-8 ||
            any(abs((bg.xy/bg.w-ndc)*ColorSize)>=1) ||
            any(abs((fg.xy/fg.w-ndc)*ColorSize)>=1)) break;
        const int2 t = int2(floor(src-SourceDejitter));
        if (any(t<0) || any(t>=int2(DepthSize))) break;
        const float depth = SourceDepth.Load(int3(t,0));
        if (!isfinite(depth) || abs(depth-z)>DepthTolerance*z+FarDepth) break;
        const int2 a = t + int2(CurrentHistoryData[15].xy);
        uint w,h; AdjacentMotion.GetDimensions(w,h);
        if (any(a<0) || any(a>=int2(w,h))) break;
        const float2 mv = AdjacentMotion.Load(int3(a,0))*CurrentHistoryData[14].xy;
        still = all(isfinite(mv)) && all(floor((src+mv)*scale)==pixel);
    } while (false);
    return still;
}

// A depth edge in the old eye may belong entirely to the background.
// The current eye cannot validate either side through a nearer occluder.
// Require the centre tap itself to be covered, not a neighbour across the edge.
bool larp_covered(float2 ndc, float z) {
    const float4 q = mul(float4(ndc,z,1), BackwardSource);
    const float2 uv = q.xy / max(q.w,1e-8) * float2(.5,-.5) + .5;
    const int2 t = int2(floor(uv * DepthSize - SourceDejitter));
    const float surface = SourceDepth.Load(int3(clamp(t,0,int2(DepthSize)-1),0));
    return all(isfinite(q)) && q.w > 1e-8 && all(t >= 0) && all(t < int2(DepthSize)) &&
           isfinite(surface) && surface > max(0,q.z/q.w) * 1.18 + FarDepth;
}

bool larp_hidden_history(float2 ndc, uint word, float2 matched, float near_z,
                         out float2 previous_uv) {
    previous_uv = 0;
    bool keep = false;
    [unroll] do {
        const uint required = 4u | 256u | 512u | 262144u;
        const float z = asfloat(word & ~3u);
        if ((Flags & required) != required || (Flags & (4096u | 8192u)) != 0 ||
            (word & HistoryLockedBit) != 0 || !original_is_adjacent() ||
            SceneState[uint2(4,0)] == 0 || z >= LockedDepth || near_z >= LockedDepth) break;
        if (!larp_covered(ndc,z)) break;
        const float4 old = mul(float4(ndc,z,1), BackwardHistory);
        if (!all(isfinite(old)) || old.w <= 1e-8) break;
        previous_uv = old.xy/old.w * float2(.5,-.5) + .5;
        if (any(previous_uv < 0) || any(previous_uv >= 1)) break;
        // HistoryOffset has 1/8-depth-texel granularity. Compare the selected
        // sample to the predicted camera warp, never to an unwarped screen XY.
        const float2 error = (previous_uv - matched / float2(DepthSize)) * ColorSize;
        if (length(error) > .25) break;
        if (near_z > 0) {
            if (!larp_covered(ndc,near_z)) break;
            const float4 edge = mul(float4(ndc,near_z,1), BackwardHistory);
            if (!all(isfinite(edge)) || edge.w <= 1e-8 ||
                length((edge.xy/edge.w - old.xy/old.w) * .5 * ColorSize) > .25) break;
        }
        keep = true;
    } while (false);
    return keep;
}

// The old colour may contain an antialiased foreground edge on a
// background depth texel. Keep that blend only when both sides travel
// together. Use the same composed eye interval on both sides so neither
// head rotation nor the stereo baseline alone triggers a rejection.
bool larp_coherent_edge(int2 center, float z, float foreground, float2 toward) {
    bool coherent = false;
    [unroll] do {
        if (any(MotionScale == 0) || !all(isfinite(MotionScale)) ||
            SceneState[uint2(4,0)] == 0 || !original_is_adjacent() ||
            z <= SkyDepth || foreground >= LockedDepth || length(toward) < .25) break;
#ifdef XRFG_LARP_CABIN
        if ((Flags & CabinFlag) != 0) break;
#endif
        const int2 step = int2(round(toward * (HaloRadius / max(abs(toward.x),abs(toward.y)))));
        int2 hi = center + step;
        int2 lo = center - step;
        if (any(hi < 0) || any(hi >= int2(DepthSize)) || any(lo < 0) || any(lo >= int2(DepthSize))) break;
        float back = HistoryDepth.Load(int3(lo,0));
        if (abs(back-z) > DepthTolerance * max(back,z) + FarDepth) {
            lo = clamp(center,int2(0,0),int2(DepthSize)-1);
            back = HistoryDepth.Load(int3(lo,0));
        }
        float front = HistoryDepth.Load(int3(hi,0));
        // A thin foreground may span only the first texel across the edge.
        if (abs(front-foreground) > DepthTolerance * max(front,foreground) + FarDepth) {
            hi = center + int2(round(normalize(toward)));
            front = HistoryDepth.Load(int3(hi,0));
        }
        if (!isfinite(front) || !isfinite(back) || back <= SkyDepth || front >= LockedDepth ||
            front <= back * EdgeRatio + FarDepth ||
            abs(back-z) > DepthTolerance * max(back,z) + FarDepth ||
            abs(front-foreground) > DepthTolerance * max(front,foreground) + FarDepth) break;
        const float2 a = PreviousEyeMotion.Load(int3(lo,0));
        const float2 b = PreviousEyeMotion.Load(int3(hi,0));
        if (!all(isfinite(a)) || !all(isfinite(b)) || any(max(abs(a),abs(b)) >= 65504)) break;
        const float2 delta = (a-b)*MotionScale;
        coherent = dot(delta,delta) <= 1.0; // one depth texel over two AER publications
    } while (false);
    return coherent;
}

// Only rescue an already matched sample vetoed by the history halo test.
// A missing foreground splat can be a jitter phase, not a moving edge.
// Check both depths for camera travel, then test the current foreground
// in the *source* eye, accounting for its own stereo disparity.
bool larp_still_edge(float2 ndc, float2 depth_pixel, float2 at_scene, uint word,
                     float z, float foreground, float2 toward, bool history_only) {
    bool still = false;
    LARP_GATE(1u);
    [unroll] do {
        // History first, current motion, adjacent N1 and colour-aligned vectors.
        const uint required = 4u | 256u | 512u | 262144u;
        if ((Flags & required) != required || (Flags & (4096u | 8192u)) != 0 ||
            (word & HistoryLockedBit) != 0 || !original_is_adjacent() ||
            SceneState[uint2(4,0)] == 0 || z <= SkyDepth) break;

        const float2 scale = float2(ColorSize) / float2(DepthSize);
        // A small head turn moves both sides of a stationary edge. Bound
        // their relative motion separately from the common camera shift.
        // All limits are in output pixels, independent of render scale.
        const float tolerance = 0.125;
        LARP_GATE(2u);
        const float4 bg = mul(float4(ndc,z,1), BackwardHistory);
        const float4 fg = mul(float4(ndc,foreground,1), BackwardHistory);
        if (!all(isfinite(bg)) || !all(isfinite(fg)) || bg.w <= 1e-8 || fg.w <= 1e-8) break;
        const float2 shift = (at_scene - depth_pixel) * scale;
        const float2 back = (bg.xy/bg.w - ndc) * float2(.5,-.5) * ColorSize;
        const float2 front = (fg.xy/fg.w - ndc) * float2(.5,-.5) * ColorSize;
        // Expand only where both normal paths would leave a hole. Keep
        // the original limits when a reliable current colour is available.
        bool micro = history_only && length(shift-back) <= .5 && max(length(back),length(front)) <= 1.5 &&
                     length(front-back) <= .35;
#ifdef XRFG_LARP_CABIN
        micro = micro && (Flags & CabinFlag) == 0;
#endif
        if (!micro) {
            if (length(shift) > tolerance) break;
            LARP_GATE(3u);
            if (max(length(back),length(front)) > tolerance) break;
        }

        // Look just inside the occluder, away from mixed edge texels.
        LARP_GATE(4u);
        if (!micro && length(toward) < 0.25) break;
        const float2 probe = floor(at_scene - HistoryDejitter) + 0.5 + HistoryDejitter +
                             toward + toward/max(length(toward),.25);
        const float2 uv = (probe - (micro ? front / scale : 0)) / float2(DepthSize);
        const float4 src = mul(float4(uv * float2(2,-2) + float2(-1,1), foreground, 1), BackwardSource);
        if (!all(isfinite(src)) || src.w <= 1e-8) break;
        int2 t = int2(floor((src.xy/src.w * float2(.5,-.5) + .5) * DepthSize - SourceDejitter));
        if (any(t < 0) || any(t >= int2(DepthSize))) break;
        float depth = SourceDepth.Load(int3(t,0));
        const float expected = src.z/src.w;
        // A thin pole can miss the probe entirely between jitter phases.
        // In that case check the actual current ray through the matched
        // background. It must see that surface or a stationary occluder.
        [branch] if (length(toward) < .25 || !isfinite(depth) || depth <= SkyDepth ||
                    abs(depth - expected) > DepthTolerance * max(depth, expected) + FarDepth) {
            if (!micro) break;
            const float4 ray = mul(float4(ndc,z,1), BackwardSource);
            if (!all(isfinite(ray)) || ray.w <= 1e-8) break;
            t = int2(floor((ray.xy/ray.w * float2(.5,-.5) + .5) * DepthSize - SourceDejitter));
            if (any(t < 0) || any(t >= int2(DepthSize))) break;
            depth = SourceDepth.Load(int3(t,0));
            if (depth < (ray.z/ray.w)*(1-DepthTolerance)-FarDepth) break;
            // A stationary background vector alone cannot validate a
            // departed foreground. If the ray is exposed, require the
            // current image to corroborate the old colour as well.
            [branch] if (depth <= (ray.z/ray.w)*(1+DepthTolerance)+FarDepth) {
                const float2 ray_uv = ray.xy/ray.w * float2(.5,-.5) + .5;
                const float3 now = SourceColor.SampleLevel(LinearClamp,ray_uv,0).rgb;
                const float3 then = sample_nearest(HistoryColor,at_scene/DepthSize).rgb;
                if (any(abs(now-then) > .08)) break;
            }
            const float4 visible = mul(float4(ndc,depth,1),BackwardHistory);
            if (!all(isfinite(visible)) || visible.w <= 1e-8 ||
                length((visible.xy/visible.w-bg.xy/bg.w)*.5*ColorSize) > .35) break;
        }
        if (!isfinite(depth) || depth <= SkyDepth || depth >= LockedDepth) break;

        // Compare the raw N1 vector against the exact source -> old peer camera.
        // The LARP field is colour-aligned. Jitter affects addresses only.
        LARP_GATE(5u);
        uint w = 0, h = 0; AdjacentMotion.GetDimensions(w,h);
        const int2 address = t + int2(CurrentHistoryData[15].xy);
        if (any(address < 0) || any(address >= int2(w,h))) break;
        const float2 raw = AdjacentMotion.Load(int3(address,0));
        if (!all(isfinite(raw)) || any(abs(raw) >= 65504)) break;
        const float2 here = float2(t) + .5 + SourceDejitter;
        const float2 xy = here / float2(DepthSize) * float2(2,-2) + float2(-1,1);
        const float4 old = current_history_transform(float4(xy,depth,1), 0);
        if (!all(isfinite(old)) || old.w <= 1e-8) break;
        const float2 camera = (old.xy/old.w - xy) * float2(.5,-.5) * DepthSize;
        const float2 residual = raw * CurrentHistoryData[14].xy - camera;
        still = length(residual * scale) <= (micro ? .375 : tolerance);
        LARP_GATE(still ? (micro ? 13u : 7u) : 6u);
    } while (false);
    return still;
}

// Only change the reference for a rotation about the viewer. During a
// chase-camera orbit, translation can cancel the turn on the subject.
// Compare the center ray's angular shift with the translation term at the
// existing near-object distance. Include forward travel in that bound.
bool larp_turn_in_place() {
    const float2 turn = BackwardHistory[3].xy;
    const float3 travel = BackwardHistory[2].xyw*LockedDepth;
    const float2 pixels = .5*turn*float2(DepthSize);
    return dot(pixels,pixels) > 1.0 && dot(turn,turn) > 4.0*dot(travel,travel);
}

// A depth match can still cross a moving contour. A rolling tire and
// the bumper above it, for instance, can be at nearly identical depths.
// Only arbitrate a displaced sample against a real, visible stereo hit.
// Occlusions without such a hit and the near/cabin path remain untouched.
bool larp_crossed_contour(float2 source_at, float z, float history_z,
                          float2 ndc, float2 donor,
                          float3 stereo, float3 history, bool fringe, bool tracked) {
    bool crossed = false;
    [unroll] do {
        const uint required = 256u | 512u;
        if ((Flags & required) != required || !original_is_adjacent()) break;
        if (min(z,history_z) <= SkyDepth || max(z,history_z) >= LockedDepth) break;
#ifdef XRFG_LARP_CABIN
        if (cabin_depth(z) || cabin_depth(history_z)) break;
#endif
        const float3 third = 1.0 / 3.0;
        const float gap = dot(abs(stereo-history),third);
        [branch] if (gap <= 4 * ArbiterGap) break;
        // Compare both samples in the previous orientation of this eye.
        // The ray at infinity removes view rotation without applying world
        // translation to a followed object such as the player's vehicle.
        float2 uv = ndc*float2(.5,-.5)+.5;
        [branch] if (larp_turn_in_place()) {
            const float4 ray = mul(float4(ndc,0,1),BackwardHistory);
            if (!all(isfinite(ray)) || ray.w <= 1e-8) break;
            uv = ray.xy/ray.w*float2(.5,-.5)+.5;
            if (any(uv<0) || any(uv>=1)) break;
        }
        const float2 target = uv*float2(DepthSize);
        const float2 shift = donor-target;
        if (dot(shift,shift) <= 1.0) break;
        const float3 local = sample_nearest(HistoryColor,uv).rgb;
        const float agreement = dot(abs(local-stereo),third);
        const float mismatch = min(gap,dot(abs(local-history),third));
        const bool agrees = agreement + ArbiterGap < mismatch;
        // A tracked contour may lie just beyond the stereo silhouette
        // after depth quantization. Check for a depth step in this eye.
        if (agrees && fringe) { crossed = true; break; }
        [branch] if (agrees && tracked) {
            const int2 last = int2(DepthSize)-1;
            const int2 here = clamp(int2(floor(target-HistoryDejitter)),0,last);
            const int2 there = clamp(int2(floor(donor-HistoryDejitter)),0,last);
            const float za = HistoryDepth.Load(int3(here,0));
            const float zb = HistoryDepth.Load(int3(there,0));
            if (min(za,zb)>SkyDepth && abs(za-zb)>DepthTolerance*max(za,zb)+FarDepth) {
                crossed = true; break;
            }
        }
        // At similar depths require a velocity jump of at least one
        // texel and a quarter of the displacement. Compare both endpoints
        // in the same adjacent field to cancel their common stereo shift.
        const int2 a = int2(floor(source_at-SourceDejitter));
        const int2 b = int2(floor(source_at+shift-SourceDejitter));
        if (any(a<0) || any(b<0) || any(a>=int2(DepthSize)) || any(b>=int2(DepthSize))) break;
        const int2 crop = int2(CurrentHistoryData[15].xy);
        const float2 m = AdjacentMotion.Load(int3(a+crop,0));
        const float2 n = AdjacentMotion.Load(int3(b+crop,0));
        if (!all(isfinite(m)) || !all(isfinite(n)) || any(max(abs(m),abs(n))>=65504)) break;
        const float2 delta = (m-n)*CurrentHistoryData[14].xy;
        if (dot(delta,delta) <= max(1.0,0.0625*dot(shift,shift))) break;
        // A rotating surface may also translate slightly. Check whether
        // this eye saw the stereo color nearby, before the motion lookup
        // crossed onto the adjacent surface.
        crossed = agrees;
        [branch] if (!agrees && dot(shift,shift)>9.0) {
            const float2 nearby = (target+1.5*normalize(shift))/float2(DepthSize);
            const float3 support = sample_nearest(HistoryColor,nearby).rgb;
            crossed = dot(abs(support-stereo),third) + ArbiterGap < gap * .5;
        }
    } while (false);
    return crossed;
}
