//! Post-reconstruction DLSS-G. Owned by the single OpenXR worker, independent
//! of the title's pre-AFW generator and its pacer. All inputs are HUD-less.
use super::*;

static STATE: AtomicU32 = AtomicU32::new(0);
pub(crate) fn status() -> &'static str {
    if crate::vr::hybrid_selected() {
        return match STATE.load(Relaxed) {
            1=>"DLSS FG 2x after Hybrid",
            2=>"DLSS FG unavailable (Hybrid only)",
            _=>"DLSS FG waiting for Hybrid",
        };
    }
    match STATE.load(Relaxed) {
        1 => "DLSS FG 2x after AFW",
        2 => "DLSS FG unavailable (AFW only)",
        _ => "DLSS FG waiting for AFW",
    }
}

// Latch only after successful generation. A brief input gap must not change
// the producer's rate. Unlock on sustained loss, shutdown or NGX failure.
static LAST_GENERATED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn recent(now: u64, last: u64) -> bool {
    last != 0 && now.saturating_sub(last) < 250
}

pub(crate) fn running() -> bool {
    let state = STATE.load(Relaxed);
    if crate::vr::hybrid_selected() { return state == 1; }
    state != 2 && recent(crate::vr::elapsed_ms(), LAST_GENERATED.load(Relaxed))
}

pub(crate) struct Pair<'a> {
    pub color: [&'a ID3D12Resource; 2],
    pub depth: [&'a ID3D12Resource; 2],
    pub motion: &'a ID3D12Resource,
    pub camera: Camera,
    pub current: usize,
    pub baseline: f32,
    pub seq: u64,
}

#[derive(Default)]
pub(crate) struct Interpolator {
    features: [Option<NgxDlssFeature>; 2],
    output: [Option<ID3D12Resource>; 2],
    last: Option<(u64, usize, f32, [View; 2], Instant)>,
    failed: bool,
    resets: [u32; 6],
}

impl Drop for Interpolator {
    fn drop(&mut self) {
        LAST_GENERATED.store(0, Relaxed);
        STATE.store(0, Relaxed);
    }
}

impl Interpolator {
    pub fn take_resets(&mut self) -> [u32;6] {
        std::mem::take(&mut self.resets)
    }

    pub fn has_resources(&self) -> bool {
        self.failed || self.features[0].is_some()
    }
    // No evaluation on a missing guide. The next call still validates sequence,
    // alternating eye, spacing, FOV and time before using either eye's history.
    pub fn guide_gap(&mut self) {
        if self.last.as_ref().is_some_and(|v| v.4.elapsed() >= Duration::from_millis(100)) {
            self.interrupt();
        }
    }

    pub fn interrupt(&mut self) {
        self.last = None;
        if !self.failed {
            STATE.store(0, Relaxed);
        }
    }

    // Called after the prior VR fence. Keep both feature handles and output
    // textures alive even on a partial failure until this list has retired.
    pub fn record(
        &mut self,
        list: &ID3D12GraphicsCommandList,
        pair: Pair<'_>,
    ) -> Option<[ID3D12Resource; 2]> {
        if self.failed || self.last.as_ref().is_some_and(|v| v.0 == pair.seq) {
            return None;
        }
        match self.generate(list, pair) {
            Ok(result) => {
                if result.is_some() {
                    LAST_GENERATED.store(crate::vr::elapsed_ms(), Relaxed);
                }
                if result.is_some() && STATE.swap(1, Relaxed) != 1 {
                    crate::vr::vr_log(
                        if crate::vr::hybrid_selected() {"vr: post-Hybrid DLSS FG 2x active"} else {"vr: post-AFW DLSS FG 2x active (independent left/right optical flow)"},
                    );
                }
                result
            }
            Err(reason) => {
                self.failed = true;
                STATE.store(2, Relaxed);
                crate::vr::vr_log(&format!(
                    "vr: post-reconstruction DLSS FG unavailable: {reason}. Using real stereo pairs."
                ));
                None
            }
        }
    }

    fn generate(
        &mut self,
        list: &ID3D12GraphicsCommandList,
        pair: Pair<'_>,
    ) -> Result<Option<[ID3D12Resource; 2]>, String> {
        let desc = unsafe { pair.color[0].GetDesc() };
        let size = [desc.Width as u32, desc.Height];
        let made = Made {
            picture: (size[0], size[1], desc.Format.0),
            render: size,
            flags: 0,
        };
        let mut inputs = Inputs {
            serial: 0,
            nr_epoch: 0,
            copies: Arc::new(InputCopies {
                depth: pair.depth[0].clone(),
                vectors: pair.motion.clone(),
                made_for: unsafe { [pair.depth[0].GetDesc(), pair.motion.GetDesc()] },
            }),
            render: size,
            vectors_size: size,
            vectors_scale: [0.0; 2],
            jitter: [0.0; 2],
            reset: false,
            planes: [pair.camera.near, pair.camera.far],
            fov: pair.camera.fov_degrees.to_radians(),
            depth_inverted: true,
            vectors_jittered: false,
            vectors_at_output: true,
            per_eye_vectors: false,
            camera: None,
            consumed: Default::default(),
        };
        let Some(view) = View::of(&pair.camera, &inputs) else {
            self.interrupt();
            return Ok(None);
        };
        let mut views = [view; 2];
        let mut other = pair.camera;
        // Match the signed translation used by the PureDark bridge.
        let offset = if pair.current == 0 {
            pair.baseline
        } else {
            -pair.baseline
        };
        for i in 0..3 {
            other.matrix[3][i] += other.matrix[0][i] * offset;
        }
        views[1 - pair.current] = View::of(&other, &inputs).ok_or("invalid eye pose")?;
        let reason = match &self.last {
            None => Some(0),
            Some((seq, ..)) if seq.checked_add(1) != Some(pair.seq) => Some(1),
            Some((_, eye, ..)) if *eye == pair.current => Some(2),
            Some((_, _, base, ..)) if !((base - pair.baseline).abs() < 0.0001) => Some(3),
            Some((_, _, _, prev, _)) if !((prev[0].fov - view.fov).abs() < 0.01) => Some(4),
            Some((.., when)) if when.elapsed() >= Duration::from_millis(100) => Some(5),
            _ => None,
        };
        let previous = if let Some(i) = reason {
            self.resets[i] += 1;
            None
        } else { self.last };
        for i in 0..2 {
            if self.features[i]
                .as_ref()
                .is_some_and(|f| f.made_for != made)
            {
                return Err("resolution changed, restart required".into());
            }
            if self.features[i].is_none() {
                let mut out = desc;
                out.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
                self.output[i] = Some(texture(&out, INPUT_REST).ok_or("output allocation failed")?);
                self.features[i] = Some(
                    make_ngx_dlss_feature(list, made)
                        .ok_or_else(|| format!("NGX creation failed for eye {i}"))?,
                );
            }
        }
        if self.features[0].as_ref().unwrap().handle == self.features[1].as_ref().unwrap().handle {
            return Err("NGX shared the two eye histories".into());
        }
        for i in 0..2 {
            Arc::get_mut(&mut inputs.copies).unwrap().depth = pair.depth[i].clone();
            let out = self.output[i].as_ref().unwrap();
            let pictures = Pictures {
                kept: pair.color[i].clone(),
                generated: vec![out.clone()],
                over: Vec::new(),
                over_for: Vec::new(),
                made_for: made.picture,
            };
            let write = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
            unsafe { list.ResourceBarrier(&[transition(out, INPUT_REST, write)]) };
            let res = evaluate_ngx_dlss(
                list,
                self.features[i].as_ref().unwrap(),
                &pictures,
                &inputs,
                &views[i],
                previous.as_ref().map(|p| &p.3[i]),
                1,
                1,
                previous.is_none(),
                true,
            );
            unsafe { list.ResourceBarrier(&[transition(out, write, INPUT_REST)]) };
            res?;
        }
        self.last = Some((pair.seq, pair.current, pair.baseline, views, Instant::now()));
        // Reset primes history. The next consecutive frame yields one midpoint.
        Ok(previous.map(|_| self.output.each_ref().map(|o| o.as_ref().unwrap().clone())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::{Direct3D12::*, Dxgi::Common::*};

    #[test]
    fn automatic_lock_survives_transient_input_loss_only() {
        assert!(!recent(20, 0));
        for delay in [0, 14, 28, 56, 100, 249] {
            assert!(recent(500 + delay, 500));
        }
        assert!(!recent(750, 500));
    }

    #[test]
    #[ignore = "requires NVIDIA DLSS-G and LARP_DLSS_PATH; run in isolation"]
    fn post_afw_gpu() {
        let device = &crate::host::offline_host().unwrap().device;
        println!("{}", crate::dlss::prepare().unwrap());
        let tex = |format| {
            texture(
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: 1920,
                    Height: 1080,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: format,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                    ..Default::default()
                },
                INPUT_REST,
            )
            .unwrap()
        };
        let colors = [
            tex(DXGI_FORMAT_R8G8B8A8_UNORM),
            tex(DXGI_FORMAT_R8G8B8A8_UNORM),
        ];
        let depths = [tex(DXGI_FORMAT_R32_FLOAT), tex(DXGI_FORMAT_R32_FLOAT)];
        let mv = tex(DXGI_FORMAT_R16G16_FLOAT);
        let mut state = Interpolator::default();
        unsafe {
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default())
                .unwrap();
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let mut filter = crate::vr::cadence::EyeSpacing::default();
            let mut stable = 0;
            for seq in (1..=12).chain([14, 15]) {
                if seq == 8 || seq == 14 {
                    // A missed display tick preserves the next consecutive
                    // pair, but skipping an actual input still forces a reset.
                    state.guide_gap();
                    assert!(running());
                }
                let mm = if seq%2==0 {59.3} else {59.5};
                if let Some(value) = filter.observe(mm) { stable = value; }
                // First 4 frames reproduce raw IPD jitter, then hold a filtered baseline.
                let baseline = if seq<=4 {mm * 0.001} else {stable as f32 * 0.0001};
                let a: ID3D12CommandAllocator = device
                    .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                    .unwrap();
                let list: ID3D12GraphicsCommandList = device
                    .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &a, None)
                    .unwrap();
                let result = state.record(
                    &list,
                    Pair {
                        color: colors.each_ref(),
                        depth: depths.each_ref(),
                        motion: &mv,
                        camera: Camera {
                            matrix: [
                                [1., 0., 0., 0.],
                                [0., 1., 0., 0.],
                                [0., 0., 1., 0.],
                                [0., 0., 0., 1.],
                            ],
                            near: 0.1,
                            far: 1000.,
                            fov_degrees: 90.,
                            aspect: 1920. / 1080.,
                        },
                        current: seq as usize % 2,
                        baseline,
                        seq,
                    },
                );
                list.Close().unwrap();
                queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
                queue.Signal(&fence, seq).unwrap();
                fence.SetEventOnCompletion(seq, Default::default()).unwrap();
                device.GetDeviceRemovedReason().unwrap();
                assert_eq!(result.is_some(), seq > 5 && seq != 14);
            }
            assert_eq!(state.take_resets(),[1,1,0,4,0,0]);
        }
    }
}
