use super::*;
#[test]
#[ignore]
fn aim_hud_stereo_projection() {
    check_projection(1024, 1024);
}

#[test]
#[ignore = "requires D3D12"]
fn aim_hud_wide_ui_on_square_eyes() {
    // A native 16:9 UI must keep both its pixel aspect and stereo center.
    check_projection(1024, 576);
}

fn check_projection(ui_w: u32, ui_h: u32) {
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::core::Interface;

    let mut device: Option<ID3D12Device> = None;
    unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }
        .expect("D3D12CreateDevice");
    let device = device.unwrap();

    let qdesc = D3D12_COMMAND_QUEUE_DESC {
        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
        ..Default::default()
    };
    let queue: ID3D12CommandQueue = unsafe { device.CreateCommandQueue(&qdesc) }.expect("queue");
    let alloc: ID3D12CommandAllocator =
        unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }.expect("alloc");
    let list: ID3D12GraphicsCommandList =
        unsafe { device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None) }
            .expect("list");
    unsafe { list.Close().unwrap() };
    let fence: ID3D12Fence =
        unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("fence");
    let event =
        unsafe { windows::Win32::System::Threading::CreateEventW(None, false, false, None) }
            .expect("event");

    let (src_w, src_h, rw, rh, eye_w, eye_h) = (1024u32, 1024u32, 512u32, 512u32, 1024u32, 1024u32);
    let make_tex = |w: u32, h: u32, fmt: DXGI_FORMAT, state: D3D12_RESOURCE_STATES| {
        create_default_resource(
            &device,
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: w as u64,
                Height: h,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: fmt,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Flags: if state == D3D12_RESOURCE_STATE_RENDER_TARGET {
                    D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
                } else {
                    D3D12_RESOURCE_FLAG_NONE
                },
                ..Default::default()
            },
            state,
        )
        .expect("tex")
    };

    let rt = D3D12_RESOURCE_STATE_RENDER_TARGET;
    let read = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    let copy = D3D12_RESOURCE_STATE_COPY_SOURCE;
    let ui = make_tex(ui_w, ui_h, DXGI_FORMAT_R8G8B8A8_UNORM, rt);
    let scene = make_tex(src_w, src_h, DXGI_FORMAT_R8G8B8A8_UNORM, rt);
    let z = make_tex(rw, rh, DXGI_FORMAT_R32_FLOAT, rt);
    let xr_l = make_tex(eye_w, eye_h, DXGI_FORMAT_R8G8B8A8_UNORM, rt);
    let xr_r = make_tex(eye_w, eye_h, DXGI_FORMAT_R8G8B8A8_UNORM, rt);
    let mut stereo = StereoResources::new(
        &device,
        eye_w,
        eye_h,
        rw,
        rh,
        false,
        DXGI_FORMAT_R8G8B8A8_UNORM,
    )
    .unwrap();
    let mut c = StereoConstants {
        src_w,
        src_h,
        rw,
        rh,
        eye_w,
        eye_h,
        sx: 2.,
        sy: 2.,
        near_z: 0.05,
        far_z: 10000.,
        tw: 1.,
        th: 1.,
        out_l: 1.,
        in_l: 1.,
        top_l: 1.,
        bot_l: 1.,
        in_r: 1.,
        out_r: 1.,
        top_r: 1.,
        bot_r: 1.,
        rot: [1., 0., 0., 0., 1., 0., 0., 0., 1.],
        ui_scale: 1.,
        afw_baseline: 0.068,
        asw_stale_eye: 2,
        flags: F_AER | F_HAS_UI | F_DEPTH_INVERTED,
        ..Default::default()
    };
    unsafe {
        let heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: 3,
                ..Default::default()
            })
            .unwrap();
        let mut handle = heap.GetCPUDescriptorHandleForHeapStart();
        for tex in [&scene, &ui, &z] {
            device.CreateRenderTargetView(tex, None, handle);
            handle.ptr +=
                device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
        }
        let mut inv = 0.0f32;
        for (i, (on, ms, depth, eye, dir)) in [
            (false, 0, 8.0, 0, 0.0f32),
            (true, 100, 8., 0, 0.),
            (true, 130, 8., 1, 0.),
            (true, 160, 2., 0, 0.),
            (true, 160, 2., 1, 0.),
            (false, 180, 4., 1, 0.),
            (true, 190, 12., 1, 0.027),
            (false, 200, 8., 0, 0.),
        ]
        .into_iter()
        .enumerate()
        {
            alloc.Reset().unwrap();
            list.Reset(&alloc, None).unwrap();
            handle = heap.GetCPUDescriptorHandleForHeapStart();
            if i > 0 {
                for t in [&scene, &ui, &z] {
                    list.ResourceBarrier(&[transition(t, read, rt)]);
                }
                for t in [&xr_l, &xr_r] {
                    list.ResourceBarrier(&[transition(t, copy, rt)]);
                }
            }
            for (j, tex) in [&scene, &ui, &z].into_iter().enumerate() {
                let v = if j == 2 { 0.05 / depth } else { 0. };
                list.ClearRenderTargetView(handle, &[v; 4], None);
                if j == 1 {
                    let rect = windows::Win32::Foundation::RECT {
                        left: ui_w as i32 / 2 - 4,
                        top: ui_h as i32 / 2 - 4,
                        right: ui_w as i32 / 2 + 4,
                        bottom: ui_h as i32 / 2 + 4,
                    };
                    list.ClearRenderTargetView(handle, &[1.; 4], Some(&[rect]));
                }
                list.ResourceBarrier(&[transition(tex, rt, read)]);
                handle.ptr += device
                    .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV)
                    as usize;
            }
            c.reticle_tx = dir;
            c.hand_l = [ms, 0x41494D02 | eye | if on { 4 } else { 0 }];
            c.hand_r = [
                0.029759f32.to_bits(),
                (-0.0888378f32).to_bits(),
                0.0363f32.to_bits(),
            ];
            let id = i as u64 + 1;
            stereo
                .record(
                    &device,
                    &list,
                    &scene,
                    Some(&scene),
                    Some(&z),
                    None,
                    None,
                    Some(&ui),
                    None,
                    [&xr_l, &xr_r],
                    c,
                    id,
                    id,
                )
                .unwrap();
            let out = [&xr_l, &xr_r].map(|t| {
                list.ResourceBarrier(&[transition(t, rt, copy)]);
                crate::capture::read_back(&device, &list, t).unwrap()
            });
            list.Close().unwrap();
            queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            queue.Signal(&fence, id).unwrap();
            fence.SetEventOnCompletion(id, Default::default()).unwrap();
            inv = match i {
                3 => inv + (1. / depth - inv) * (1. - 2f32.powf(-30. / 45.)),
                4 => inv,
                _ if on => 1. / depth,
                _ => 0.,
            };
            for (e, (buf, fp)) in out.into_iter().enumerate() {
                let mut p = std::ptr::null_mut();
                buf.Map(0, None, Some(&mut p)).unwrap();
                let mut center = [0f32; 3];
                for j in 428..596 {
                    let row = std::slice::from_raw_parts(
                        p.cast::<u8>()
                            .add(fp.Offset as usize + fp.Footprint.RowPitch as usize * j)
                            .cast::<u32>(),
                        eye_w as usize,
                    );
                    for x in 428..596 {
                        let w = (row[x] & 255) as f32;
                        center[0] += w * (x as f32 - 511.5);
                        center[1] += w * (j as f32 - 511.5);
                        center[2] += w;
                    }
                }
                buf.Unmap(0, None);
                let x = center[0] / center[2];
                let y = center[1] / center[2];
                // A stretched UI would increase the area of this 8x8 marker.
                let area = center[2] / 255.0;
                assert!((area - 64.0).abs() < 12.0, "marker area {area}");
                let dx = 512.
                    * (dir + (0.029759 - dir * 0.0363 + if e == 0 { 0.034 } else { -0.034 }) * inv);
                let dy = 512. * 0.0888378 * inv;
                println!("frame {i} eye {e} got ({x:.3},{y:.3}) expected ({dx:.3},{dy:.3})");
                assert!((x - dx).abs() < 0.1 && (y - dy).abs() < 0.1);
            }
        }
        windows::Win32::Foundation::CloseHandle(event).unwrap();
    }
}
