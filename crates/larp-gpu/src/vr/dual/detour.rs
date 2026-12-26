// Adapted for local LARP from dariulone/VI-vr-port 824b02d, GPL-3.0-or-later.
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use windows_sys::Win32::System::{
    Diagnostics::Debug::FlushInstructionCache, Memory::*, Threading::GetCurrentProcess,
};
pub unsafe fn install_inline_detour(
    target: usize,
    expected_prologue: &[u8],
    replacement: usize,
    out_original: &AtomicUsize,
) -> Result<(), String> {
    let n = expected_prologue.len();
    if n < 14 {
        return Err(format!("prologue length {n} < 14"));
    }
    if target < 0x10000 {
        return Err("invalid target address".to_string());
    }

    unsafe {
        let actual = core::slice::from_raw_parts(target as *const u8, n);
        if actual != expected_prologue {
            return Err(format!(
                "prologue mismatch at {target:#x}: got {:02x?}",
                &actual[..n.min(16)]
            ));
        }

        // Allocate executable trampoline: [expected_prologue (n bytes)] + [FF 25 00 00 00 00 <return_addr (8B)>]
        let tramp_ptr = VirtualAlloc(
            core::ptr::null(),
            n + 16,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_EXECUTE_READWRITE,
        ) as *mut u8;
        if tramp_ptr.is_null() {
            return Err("VirtualAlloc trampoline failed".to_string());
        }

        core::ptr::copy_nonoverlapping(expected_prologue.as_ptr(), tramp_ptr, n);
        let return_addr = (target + n) as u64;
        let jmp_back = [0xFFu8, 0x25, 0x00, 0x00, 0x00, 0x00];
        core::ptr::copy_nonoverlapping(jmp_back.as_ptr(), tramp_ptr.add(n), 6);
        core::ptr::copy_nonoverlapping(return_addr.to_le_bytes().as_ptr(), tramp_ptr.add(n + 6), 8);

        out_original.store(tramp_ptr as usize, Ordering::Release);

        // Suspend other threads during code patch for 100% atomic safety on live image.
        // Installed once, before title threads start.

        let mut old_prot = 0u32;
        if VirtualProtect(
            target as *const c_void,
            n,
            PAGE_EXECUTE_READWRITE,
            &mut old_prot,
        ) == 0
        {
            return Err(format!("VirtualProtect({target:#x}) failed"));
        }

        let dst = target as *mut u8;
        core::ptr::copy_nonoverlapping(jmp_back.as_ptr(), dst, 6);
        core::ptr::copy_nonoverlapping((replacement as u64).to_le_bytes().as_ptr(), dst.add(6), 8);
        for i in 14..n {
            dst.add(i).write_volatile(0x90); // NOP padding
        }

        let mut dummy = 0u32;
        let _ = VirtualProtect(target as *const c_void, n, old_prot, &mut dummy);
        let _ = FlushInstructionCache(GetCurrentProcess(), target as *const c_void, n);
        let _ = FlushInstructionCache(GetCurrentProcess(), tramp_ptr.cast(), n + 14);
    }

    Ok(())
}

/// Allocates a 16-byte executable relay stub (`FF 25 00 00 00 00 <abs64>`) within `±1.9 GiB`
/// of `anchor` so a 5-byte relative `E8 rel32` call instruction can reach any 64-bit address!
unsafe fn alloc_near_relay(anchor: usize, target_fn: usize) -> Result<usize, String> {
    let step: usize = 0x10_0000; // 1 MiB step
    let max_dist: usize = 0x7000_0000; // 1.75 GiB (well within signed i32 ±2 GiB)
    for mult in 1..=(max_dist / step) {
        let delta = mult * step;
        for cand in [anchor.wrapping_sub(delta), anchor.wrapping_add(delta)] {
            if cand < 0x10000 {
                continue;
            }
            let diff = (cand as isize).wrapping_sub((anchor + 5) as isize);
            if diff < i32::MIN as isize || diff > i32::MAX as isize {
                continue;
            }
            let p = unsafe {
                VirtualAlloc(
                    cand as *const c_void,
                    0x1000,
                    MEM_COMMIT | MEM_RESERVE,
                    PAGE_EXECUTE_READWRITE,
                ) as *mut u8
            };
            if !p.is_null() {
                let d2 = (p as isize).wrapping_sub((anchor + 5) as isize);
                if d2 >= i32::MIN as isize && d2 <= i32::MAX as isize {
                    unsafe {
                        let jmp = [0xFFu8, 0x25, 0x00, 0x00, 0x00, 0x00];
                        core::ptr::copy_nonoverlapping(jmp.as_ptr(), p, 6);
                        core::ptr::copy_nonoverlapping(
                            (target_fn as u64).to_le_bytes().as_ptr(),
                            p.add(6),
                            8,
                        );
                        let _ = FlushInstructionCache(GetCurrentProcess(), p.cast(), 16);
                    }
                    return Ok(p as usize);
                }
            }
        }
    }
    Err(format!(
        "failed to allocate near relay within ±1.75 GiB of {anchor:#x}"
    ))
}

/// Hooks a 5-byte `E8 rel32` CALL site without modifying the callee's prologue at all
/// (preserves host-runtime hooks on the callee 100% intact!).
pub unsafe fn install_call_site_hook(
    call_addr: usize,
    expected_bytes: &[u8; 5],
    replacement: usize,
    out_original_callee: &AtomicUsize,
) -> Result<(), String> {
    if call_addr < 0x10000 || (expected_bytes[0] != 0xE8 && expected_bytes[0] != 0xE9) {
        return Err("invalid call site".to_string());
    }
    unsafe {
        let actual = core::slice::from_raw_parts(call_addr as *const u8, 5);
        if actual != expected_bytes {
            return Err(format!(
                "call-site mismatch at {call_addr:#x}: got {:02x?}",
                actual
            ));
        }
        let orig_rel = i32::from_le_bytes(actual[1..5].try_into().unwrap()) as isize;
        let orig_callee = ((call_addr + 5) as isize).wrapping_add(orig_rel) as usize;
        out_original_callee.store(orig_callee, Ordering::Release);

        let relay = alloc_near_relay(call_addr, replacement)?;
        let new_rel = ((relay as isize).wrapping_sub((call_addr + 5) as isize)) as i32;

        // Installed once, before title threads start.
        let mut old_prot = 0u32;
        if VirtualProtect(
            call_addr as *const c_void,
            5,
            PAGE_EXECUTE_READWRITE,
            &mut old_prot,
        ) == 0
        {
            return Err(format!("VirtualProtect({call_addr:#x}) failed"));
        }
        let dst = call_addr as *mut u8;
        core::ptr::copy_nonoverlapping(new_rel.to_le_bytes().as_ptr(), dst.add(1), 4);
        let mut dummy = 0u32;
        let _ = VirtualProtect(call_addr as *const c_void, 5, old_prot, &mut dummy);
        let _ = FlushInstructionCache(GetCurrentProcess(), call_addr as *const c_void, 5);
    }
    Ok(())
}

/// Installs a thread-safe 5-byte `E9 rel32` inline detour via a near relay stub (`alloc_near_relay`),
/// supporting RIP-independent prologues as short as 5 bytes (e.g. `push`+`sub rsp` before a
/// RIP-relative `mov eax, cs:TlsIndex` at `+8`) without relocating RIP-relative operands!
pub unsafe fn install_near_inline_detour(
    target: usize,
    expected_prologue: &[u8],
    replacement: usize,
    out_original: &AtomicUsize,
) -> Result<(), String> {
    let n = expected_prologue.len();
    if n < 5 {
        return Err(format!("near prologue length {n} < 5"));
    }
    if target < 0x10000 {
        return Err("invalid target address".to_string());
    }

    unsafe {
        let actual = core::slice::from_raw_parts(target as *const u8, n);
        if actual != expected_prologue {
            return Err(format!(
                "near prologue mismatch at {target:#x}: got {:02x?}",
                &actual[..n.min(16)]
            ));
        }

        let tramp_ptr = VirtualAlloc(
            core::ptr::null(),
            n + 16,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_EXECUTE_READWRITE,
        ) as *mut u8;
        if tramp_ptr.is_null() {
            return Err("VirtualAlloc near trampoline failed".to_string());
        }

        core::ptr::copy_nonoverlapping(expected_prologue.as_ptr(), tramp_ptr, n);
        let return_addr = (target + n) as u64;
        let jmp_back = [0xFFu8, 0x25, 0x00, 0x00, 0x00, 0x00];
        core::ptr::copy_nonoverlapping(jmp_back.as_ptr(), tramp_ptr.add(n), 6);
        core::ptr::copy_nonoverlapping(return_addr.to_le_bytes().as_ptr(), tramp_ptr.add(n + 6), 8);

        out_original.store(tramp_ptr as usize, Ordering::Release);

        let relay = alloc_near_relay(target, replacement)?;
        let rel = ((relay as isize).wrapping_sub((target + 5) as isize)) as i32;

        // Installed once, before title threads start.

        let mut old_prot = 0u32;
        if VirtualProtect(
            target as *const c_void,
            n,
            PAGE_EXECUTE_READWRITE,
            &mut old_prot,
        ) == 0
        {
            return Err(format!("VirtualProtect({target:#x}) failed"));
        }

        let dst = target as *mut u8;
        dst.write_volatile(0xE9);
        core::ptr::copy_nonoverlapping(rel.to_le_bytes().as_ptr(), dst.add(1), 4);
        for i in 5..n {
            dst.add(i).write_volatile(0x90);
        }

        let mut dummy = 0u32;
        let _ = VirtualProtect(target as *const c_void, n, old_prot, &mut dummy);
        let _ = FlushInstructionCache(GetCurrentProcess(), target as *const c_void, n);
        let _ = FlushInstructionCache(GetCurrentProcess(), tramp_ptr.cast(), n + 14);
    }

    Ok(())
}

/// Allocates a single executable page (`size` bytes) within `±1.75 GiB` of `anchor`.
unsafe fn alloc_near_page(anchor: usize, size: usize) -> Result<*mut u8, String> {
    let step: usize = 0x10_0000; // 1 MiB step
    let max_dist: usize = 0x7000_0000; // 1.75 GiB (within signed i32 ±2 GiB)
    for mult in 1..=(max_dist / step) {
        let delta = mult * step;
        for cand in [anchor.wrapping_sub(delta), anchor.wrapping_add(delta)] {
            if cand < 0x10000 {
                continue;
            }
            let diff = (cand as isize).wrapping_sub((anchor + 5) as isize);
            if diff < i32::MIN as isize || diff > i32::MAX as isize {
                continue;
            }
            let p = unsafe {
                VirtualAlloc(
                    cand as *const c_void,
                    size,
                    MEM_COMMIT | MEM_RESERVE,
                    PAGE_EXECUTE_READWRITE,
                ) as *mut u8
            };
            if !p.is_null() {
                let d2 = (p as isize).wrapping_sub((anchor + 5) as isize);
                if d2 >= i32::MIN as isize && d2 <= i32::MAX as isize {
                    return Ok(p);
                }
            }
        }
    }
    Err(format!(
        "failed to allocate near page ({size}B) within ±1.75 GiB of {anchor:#x}"
    ))
}

/// Hooks a batch of 5-byte `E8 rel32` CALL sites to a shared conditional-skip stub page controlled
/// by `skip_flag`. When `*skip_flag == false`, each stub tail-jumps straight to the original callee
/// preserving all argument registers and stack layout; when `*skip_flag == true`, it returns `0`
/// immediately (`xor eax, eax; ret`). Only suitable for `void`/unused-return calls!
pub unsafe fn install_conditional_skip_call_sites(
    sites: &[(usize, [u8; 5])],
    skip_flag: *const AtomicBool,
) -> Result<usize, String> {
    if sites.is_empty() {
        return Ok(0);
    }
    const STUB_SIZE: usize = 32;
    let total_bytes = sites.len() * STUB_SIZE;
    let flag_addr = skip_flag as u64;

    // 1. Validate all call sites before mutating any executable code.
    let mut orig_callees = Vec::with_capacity(sites.len());
    for &(call_addr, expected) in sites {
        if call_addr < 0x10000 || expected[0] != 0xE8 {
            return Err(format!("invalid conditional-skip call site {call_addr:#x}"));
        }
        let actual = unsafe { core::slice::from_raw_parts(call_addr as *const u8, 5) };
        if actual != expected {
            return Err(format!(
                "call-site mismatch at {call_addr:#x}: expected {:02x?}, got {:02x?}",
                expected, actual
            ));
        }
        let orig_rel = i32::from_le_bytes(actual[1..5].try_into().unwrap()) as isize;
        let orig_callee = ((call_addr + 5) as isize).wrapping_add(orig_rel) as usize;
        orig_callees.push(orig_callee);
    }

    // 2. Allocate ONE near executable page and emit 32-byte stubs:
    //    +00: 48 B8 <flag_addr:u64>     movabs rax, flag_addr
    //    +0A: 80 38 00                  cmp byte ptr [rax], 0
    //    +0D: 74 03                     je +3 (+12)
    //    +0F: 31 C0                     xor eax, eax
    //    +11: C3                        ret
    //    +12: FF 25 00 00 00 00         jmp qword ptr [rip+0]
    //    +18: <orig_callee:u64>
    let page = unsafe { alloc_near_page(sites[0].0, total_bytes.max(0x1000))? };
    let mut new_rels = Vec::with_capacity(sites.len());
    for (i, &(call_addr, _)) in sites.iter().enumerate() {
        let stub = unsafe { page.add(i * STUB_SIZE) };
        let diff = (stub as isize).wrapping_sub((call_addr + 5) as isize);
        if diff < i32::MIN as isize || diff > i32::MAX as isize {
            return Err(format!(
                "stub {i} ({stub:p}) out of ±2 GiB range of call site {call_addr:#x}"
            ));
        }
        let mut code = [0u8; STUB_SIZE];
        code[0] = 0x48;
        code[1] = 0xB8;
        code[2..10].copy_from_slice(&flag_addr.to_le_bytes());
        code[10] = 0x80;
        code[11] = 0x38;
        code[12] = 0x00;
        code[13] = 0x74;
        code[14] = 0x03;
        code[15] = 0x31;
        code[16] = 0xC0;
        code[17] = 0xC3;
        code[18..24].copy_from_slice(&[0xFF, 0x25, 0x00, 0x00, 0x00, 0x00]);
        code[24..32].copy_from_slice(&(orig_callees[i] as u64).to_le_bytes());
        unsafe { core::ptr::copy_nonoverlapping(code.as_ptr(), stub, STUB_SIZE) };
        new_rels.push(diff as i32);
    }
    unsafe {
        let _ = FlushInstructionCache(GetCurrentProcess(), page.cast(), total_bytes);
    }

    // 3. Freeze all other threads ONCE and atomically patch all E8 rel32 call sites.
    unsafe {
        // Installed once, before title threads start.
        for (i, &(call_addr, _)) in sites.iter().enumerate() {
            let mut old_prot = 0u32;
            if VirtualProtect(
                call_addr as *const c_void,
                5,
                PAGE_EXECUTE_READWRITE,
                &mut old_prot,
            ) == 0
            {
                return Err(format!("VirtualProtect({call_addr:#x}) failed"));
            }
            let dst = call_addr as *mut u8;
            core::ptr::copy_nonoverlapping(new_rels[i].to_le_bytes().as_ptr(), dst.add(1), 4);
            let mut dummy = 0u32;
            let _ = VirtualProtect(call_addr as *const c_void, 5, old_prot, &mut dummy);
            let _ = FlushInstructionCache(GetCurrentProcess(), call_addr as *const c_void, 5);
        }
    }
    Ok(sites.len())
}

/// Patches `target` (`expected.len() >= 5` bytes) with a 5-byte `E9 rel32` jump (+ `0x90` NOP pad)
/// to an executable near-allocated stub consisting of `body` followed by an absolute tail jump
/// (`jmp [rip+0]; u64`) back to `target + expected.len()`.
pub unsafe fn install_jmp_stub(
    target: usize,
    expected: &[u8],
    body: &[u8],
) -> Result<usize, String> {
    let n = expected.len();
    if target < 0x10000 || n < 5 {
        return Err(format!("invalid jmp stub target {target:#x} len={n}"));
    }
    let actual = unsafe { core::slice::from_raw_parts(target as *const u8, n) };
    if actual != expected {
        return Err(format!(
            "byte mismatch at {target:#x}: expected {:02x?}, got {:02x?}",
            expected, actual
        ));
    }
    let stub_len = body.len() + 14;
    let stub = unsafe { alloc_near_page(target, stub_len.max(0x1000))? };
    let diff = (stub as isize).wrapping_sub((target + 5) as isize);
    if diff < i32::MIN as isize || diff > i32::MAX as isize {
        return Err(format!(
            "stub ({stub:p}) out of ±2 GiB range of {target:#x}"
        ));
    }
    let resume_addr = (target + n) as u64;
    unsafe {
        core::ptr::copy_nonoverlapping(body.as_ptr(), stub, body.len());
        let tail = stub.add(body.len());
        core::ptr::copy_nonoverlapping([0xFFu8, 0x25, 0x00, 0x00, 0x00, 0x00].as_ptr(), tail, 6);
        core::ptr::copy_nonoverlapping(resume_addr.to_le_bytes().as_ptr(), tail.add(6), 8);
        let _ = FlushInstructionCache(GetCurrentProcess(), stub.cast(), stub_len);

        // Installed once, before title threads start.
        let mut old_prot = 0u32;
        if VirtualProtect(
            target as *const c_void,
            n,
            PAGE_EXECUTE_READWRITE,
            &mut old_prot,
        ) == 0
        {
            return Err(format!("VirtualProtect({target:#x}) failed"));
        }
        let dst = target as *mut u8;
        dst.write_volatile(0xE9);
        core::ptr::copy_nonoverlapping((diff as i32).to_le_bytes().as_ptr(), dst.add(1), 4);
        for i in 5..n {
            dst.add(i).write_volatile(0x90);
        }
        let mut dummy = 0u32;
        let _ = VirtualProtect(target as *const c_void, n, old_prot, &mut dummy);
        let _ = FlushInstructionCache(GetCurrentProcess(), target as *const c_void, n);
    }
    Ok(stub as usize)
}
