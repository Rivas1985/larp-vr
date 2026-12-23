use super::*;
use crate::host::transition;
use windows::core::Interface;

#[test]
#[ignore = "run separately on a D3D12 adapter"]
fn cheeky_hdr_readback() {
    let detail = std::env::var_os("LARP_TEST_DETAIL").is_some();
    crate::vr::set_clarity_periphery(detail);
    crate::vr::set_clarity_history(detail);
    let dev = &crate::host::offline_host().unwrap().device;
    let rt = D3D12_RESOURCE_STATE_RENDER_TARGET;
    let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    let input = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    let r = FoveatedRect::compute([512, 384], [768, 576], 25, [0.5; 2]).unwrap();
    let tex = |w, h| {
        let mut t: Option<ID3D12Resource> = None;
        unsafe {
            dev.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: w,
                    Height: h,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
                        | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                    ..Default::default()
                },
                rt,
                None,
                &mut t,
            )
            .unwrap();
        }
        t.unwrap()
    };
    let bench = std::env::var_os("LARP_TEST_CHEEKY_BENCH").is_some();
    let src = if bench {
        tex(1792, 1664)
    } else {
        tex(544, 416)
    };
    unsafe {
        let queue: ID3D12CommandQueue = dev
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .unwrap();
        let fence: ID3D12Fence = dev.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let heap: ID3D12DescriptorHeap = dev
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: 2,
                ..Default::default()
            })
            .unwrap();
        let a = heap.GetCPUDescriptorHandleForHeapStart();
        let mut b = a;
        b.ptr += dev.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
        dev.CreateRenderTargetView(&src, None, a);
        for (i, jitter) in [[0., 0.], [-0.45, 0.35], [0.4, -0.49]]
            .into_iter()
            .enumerate()
        {
            let dst = if bench {
                tex(2688, 2496)
            } else {
                tex(768, 576)
            };
            dev.CreateRenderTargetView(&dst, None, b);
            let alloc: ID3D12CommandAllocator = dev
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .unwrap();
            let list: ID3D12GraphicsCommandList = dev
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
                .unwrap();
            let fill = |left, top, right, bottom, c| {
                list.ClearRenderTargetView(
                    a,
                    &[c, c, c, 1.],
                    Some(&[windows::Win32::Foundation::RECT {
                        left,
                        top,
                        right,
                        bottom,
                    }]),
                );
            };
            list.ClearRenderTargetView(a, &[32.; 4], None);
            fill(0, 0, 512, 384, 0.125);
            fill(40, 40, 41, 41, 16.);
            fill(80, 40, 82, 42, 16.);
            fill(120, 40, 124, 44, 16.);
            fill(40, 180, 41, 270, 8.);
            fill(170, 191, 172, 193, 16.);
            list.ClearRenderTargetView(b, &[0.5; 4], None);
            list.ResourceBarrier(&[transition(&src, rt, input), transition(&dst, rt, uav)]);
            if bench {
                let full =
                    FoveatedRect::compute([1792, 1664], [2688, 2496], 25, [0.575, 0.575]).unwrap();
                // Keep the batch below the 64-table descriptor ring.
                for _ in 0..24 {
                    assert!(run_periph(&list, &src, &dst, full, jitter));
                    run_feather(&list, &src, &dst, full, jitter);
                }
                list.ResourceBarrier(&[transition(&src, input, rt), transition(&dst, uav, rt)]);
                list.Close().unwrap();
                for batch in 0..4 {
                    let start = std::time::Instant::now();
                    queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
                    let signal = 1 + i as u64 * 4 + batch;
                    queue.Signal(&fence, signal).unwrap();
                    fence
                        .SetEventOnCompletion(signal, Default::default())
                        .unwrap();
                    println!(
                        "Cheeky 2688x2496 batch {batch}: {:.3} ms/pass including clears and sync amortized",
                        start.elapsed().as_secs_f64() * 1000. / 24.
                    );
                    dev.GetDeviceRemovedReason().unwrap();
                }
                continue;
            }
            assert!(run_periph(&list, &src, &dst, r, jitter));
            run_feather(&list, &src, &dst, r, jitter);
            list.ResourceBarrier(&[
                transition(&src, input, rt),
                transition(&dst, uav, D3D12_RESOURCE_STATE_COPY_SOURCE),
            ]);
            let (buf, fp) = crate::capture::read_back(dev, &list, &dst).unwrap();
            list.Close().unwrap();
            queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            queue.Signal(&fence, i as u64 + 1).unwrap();
            fence
                .SetEventOnCompletion(i as u64 + 1, Default::default())
                .unwrap();
            dev.GetDeviceRemovedReason().unwrap();
            let mut ptr = std::ptr::null_mut();
            buf.Map(0, None, Some(&mut ptr)).unwrap();
            let red = |x: usize, y: usize| {
                ptr.cast::<u8>()
                    .add(fp.Offset as usize + y * fp.Footprint.RowPitch as usize + x * 8)
                    .cast::<u16>()
                    .read()
            };
            let peak = |x, y| {
                (y..y + 12)
                    .map(|v| (x..x + 12).map(|u| red(u, v)).max().unwrap())
                    .max()
                    .unwrap()
            };
            let hot = [peak(56, 56), peak(116, 56), peak(176, 56), peak(252, 282)];
            println!(
                "jitter={jitter:?} HDR peaks (half bits) {hot:x?}, line={:x}",
                peak(56, 300)
            );
            assert_eq!(red(384, 288), 0x3800, "center DLSS value");
            assert_eq!(red(767, 575), 0x3000, "no texture padding");
            assert!(peak(56, 300) >= 0x4400, "preserve bright line");
            assert!(hot.iter().all(|v| *v < 0x3800), "isolated peak above 0.5");
            buf.Unmap(0, None);
        }
    }
}
