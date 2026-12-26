// Adapted for local LARP from dariulone/VI-vr-port 824b02d, GPL-3.0-or-later.
use core::ffi::c_void;
use windows_sys::Win32::System::Memory::*;
fn is_readable_protect(p: u32) -> bool {
    if (p & (PAGE_GUARD | PAGE_NOACCESS)) != 0 {
        return false;
    }
    let base = p & 0xFF;
    matches!(
        base,
        PAGE_READONLY
            | PAGE_READWRITE
            | 0x08 // PAGE_WRITECOPY
            | PAGE_EXECUTE_READ
            | PAGE_EXECUTE_READWRITE
            | PAGE_EXECUTE_WRITECOPY
    )
}
pub fn is_committed_readable(addr: usize, len: usize) -> bool {
    if addr < 0x10000 || (addr >> 47) != 0 || len == 0 {
        return false;
    }
    let Some(end_addr) = addr.checked_add(len) else {
        return false;
    };
    unsafe extern "system" {
        fn GetTickCount64() -> u64;
    }
    thread_local! {
        static CACHE: core::cell::RefCell<([(usize, usize, u64); 16], usize)> =
            const { core::cell::RefCell::new(([(0, 0, 0); 16], 0)) };
    }
    let now = unsafe { GetTickCount64() };
    let hit = CACHE.with(|c| {
        let (arr, _) = &*c.borrow();
        for &(lo, hi, exp) in arr {
            if addr >= lo && end_addr <= hi && now <= exp {
                return true;
            }
        }
        false
    });
    if hit {
        return true;
    }
    let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { core::mem::zeroed() };
    let got = unsafe {
        VirtualQuery(
            addr as *const c_void,
            &mut mbi,
            core::mem::size_of_val(&mbi),
        )
    };
    if got == 0 || mbi.State != MEM_COMMIT || !is_readable_protect(mbi.Protect) {
        return false;
    }
    let lo = mbi.BaseAddress as usize;
    let hi = lo.saturating_add(mbi.RegionSize);
    if end_addr <= hi {
        // `MEM_IMAGE` (0x1000000) static PE regions stay committed for process lifetime; heap arenas use 500 ms TTL.
        const MEM_IMAGE_TYPE: u32 = 0x0100_0000;
        let exp = if mbi.Type == MEM_IMAGE_TYPE {
            u64::MAX
        } else {
            now.saturating_add(500)
        };
        CACHE.with(|c| {
            let mut b = c.borrow_mut();
            let idx = b.1 & 15;
            b.0[idx] = (lo, hi, exp);
            b.1 = idx.wrapping_add(1);
        });
        true
    } else {
        false
    }
}
