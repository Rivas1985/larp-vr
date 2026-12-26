// Adapted for local LARP from dariulone/VI-vr-port 824b02d, GPL-3.0-or-later.
const RVA_UI_FRONTEND_ACTIVE: usize = 0x0984_8C01;
const RVA_USER_PAUSE: usize = 0x0ABB_E2E0;
const RVA_MENU_PAUSE: usize = 0x0ABB_E2E1;
pub fn menu_pause_flags(base: usize) -> (u8, u8, u8) {
    if base == 0 {
        return (1, 0, 0);
    }
    unsafe {
        (
            *((base + RVA_UI_FRONTEND_ACTIVE) as *const u8),
            *((base + RVA_USER_PAUSE) as *const u8),
            *((base + RVA_MENU_PAUSE) as *const u8),
        )
    }
}
pub fn is_menu_or_pause_active(base: usize) -> bool {
    if base == 0 {
        return true;
    }
    unsafe {
        *((base + RVA_UI_FRONTEND_ACTIVE) as *const u8) != 0
            || *((base + RVA_USER_PAUSE) as *const u8) != 0
            || *((base + RVA_MENU_PAUSE) as *const u8) != 0
    }
}
