// Hardware regression for the actual SR dispatch, including pose stamps,
// cache ping-pong, the two extra PSOs and the lease given to Hybrid.
use super::*;
use std::mem::ManuallyDrop;
use windows::core::Interface;

const W: u32 = 64;
const H: u32 = 48;
static FRAME: AtomicU32 = AtomicU32::new(0);

fn camera() -> Option<crate::dlssfg::Camera> {
    let n = FRAME.load(Relaxed);
    let eye = n & 1;
    Some(crate::dlssfg::Camera {
        matrix: [
            [1., 0., 0., 0.],
            [0., 1., 0., 0.],
            [0., 0., 1., 0.],
            [0.064 * eye as f32, 0., -0.14 * n as f32, 1.],
        ],
        near: f32::from_bits((0.1_f32.to_bits() & !127) | (2 * n + eye)),
        far: 1000.,
        fov_degrees: 90.,
        aspect: W as f32 / H as f32,
    })
}

#[test]
#[ignore = "D3D12 hardware, run in a separate process with a fresh camera source"]
fn cabin_same_eye_gpu() {
    // Select the bundled Agility SDK before the first device in this test process.
    unsafe {
        let mut sdk: Option<ID3D12SDKConfiguration> = None;
        D3D12GetInterface(&CLSID_D3D12SDKConfiguration, &mut sdk).unwrap();
        if let Err(e) = sdk.unwrap().SetSDKVersion(620, s!(".\\D3D12\\")) {
            eprintln!("Agility override unavailable, testing the system D3D12 runtime: {e}");
        }
    }
    let host = crate::host::offline_host().unwrap();
    let dev = &host.device;
    crate::dlssfg::set_camera_source(camera);
    crate::vr::set_stereo_mode(8);
    crate::vr::set_in_vehicle(true);
    let cmds = host.new_list().unwrap();
    let list = &cmds.list;
    let read = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    let rt = D3D12_RESOURCE_STATE_RENDER_TARGET;
    let copy = D3D12_RESOURCE_STATE_COPY_SOURCE;
    let tex = |format| {
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D, Width: W.into(), Height: H,
            DepthOrArraySize: 1, MipLevels: 1, Format: format, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, ..Default::default()
        };
        let mut res: Option<ID3D12Resource> = None;
        unsafe { dev.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, rt, None, &mut res) }.unwrap();
        res.unwrap()
    };
    let depth = tex(DXGI_FORMAT_R32_FLOAT);
    let mv = [tex(DXGI_FORMAT_R16G16_FLOAT), tex(DXGI_FORMAT_R16G16_FLOAT)];
    // SAFETY: all resources remain in scope through the fence. Each
    // RG16F row occupies 256 bytes. Read the centre sample from each.
    unsafe {
        let heap: ID3D12DescriptorHeap = dev.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 3, ..Default::default()
        }).unwrap();
        for (i, t) in [&depth, &mv[0], &mv[1]].into_iter().enumerate() {
            let mut handle = heap.GetCPUDescriptorHandleForHeapStart();
            handle.ptr += i * dev.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
            dev.CreateRenderTargetView(t, None, handle);
            let x = [0.125, -2., 2.][i];
            list.ClearRenderTargetView(handle, &[x, 0., 0., 0.], None);
            list.ResourceBarrier(&[transition(t, rt, read)]);
        }
        let mut rb: Option<ID3D12Resource> = None;
        let stride = u64::from(H) * 256;
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER, Width: stride * 8, Height: 1,
            DepthOrArraySize: 1, MipLevels: 1, Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, ..Default::default()
        };
        dev.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
            D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut rb,
        ).unwrap();
        let rb = rb.unwrap();
        let mut count = 0;
        for n in 0..=12 {
            FRAME.store(n, Relaxed);
            crate::vr::set_third_person_active(n == 6);
            crate::vr::framegen::set_alternate_mode(if n < 6 { 1 } else { 2 }, n != 7 && n != 12);
            let cam = camera().unwrap();
            let result = fix(
                &cmds, &depth, &mv[(n & 1) as usize], [W, H], [1., 1.], [cam.near, cam.far],
                cam.fov_degrees.to_radians(), true, false, true, [0., 0.], false, false,
            );
            let expected = matches!(n, 4 | 5 | 10 | 11);
            let pair = result.and_then(|(_, sr, guide)| Some((sr, guide?.cabin?)));
            assert_eq!(pair.is_some(), expected, "frame {n}");
            if let Some((sr, guide)) = pair {
                assert_ne!(sr.as_raw(), guide.as_raw());
                for src in [&sr, guide.as_ref()] {
                    let mut from = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: ManuallyDrop::new(Some(src.clone())),
                        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                    };
                    let fp = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: count * stride, Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT_R16G16_FLOAT, Width: W, Height: H, Depth: 1, RowPitch: 256,
                        },
                    };
                    let mut to = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: ManuallyDrop::new(Some(rb.clone())),
                        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: fp },
                    };
                    list.ResourceBarrier(&[transition(src, read, copy)]);
                    list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                    list.ResourceBarrier(&[transition(src, copy, read)]);
                    ManuallyDrop::drop(&mut from.pResource);
                    ManuallyDrop::drop(&mut to.pResource);
                    count += 1;
                }
            }
        }
        list.Close().unwrap();
        let fence: ID3D12Fence = dev.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        host.run_own(list, &fence, 1).unwrap();
        fence.SetEventOnCompletion(1, windows::Win32::Foundation::HANDLE::default()).unwrap();
        assert_eq!(fence.GetCompletedValue(), 1);
        assert_eq!(count, 8);
        let mut p = std::ptr::null_mut();
        rb.Map(0, None, Some(&mut p)).unwrap();
        for n in 0..count {
            let ptr = p.cast::<u8>().add((n * stride + stride / 2 + 128) as usize).cast::<u16>();
            let xy = [f16_to_f32(*ptr), f16_to_f32(*ptr.add(1))];
            println!("eye sample {n} SR then Hybrid: {xy:?}");
            if n % 2 == 0 {
                assert!(xy[0].abs() > 0.1);
            } else {
                assert_eq!(xy, [0., 0.]);
            }
        }
        rb.Unmap(0, None);
    }
}
