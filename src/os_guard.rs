//! Physical-input panic guard (client, Windows): a low-level keyboard hook
//! watches for the real Alt+F10 and toggles a block on every OS-level input
//! tool. A click-through overlay always shows the current state and the
//! shortcut. The user's own devices keep working (that is how they press
//! Alt+F10 again to unblock); only MCP-injected input is gated.

use std::sync::atomic::{AtomicBool, Ordering};

static BLOCKED: AtomicBool = AtomicBool::new(false);

pub fn blocked() -> bool {
    BLOCKED.load(Ordering::SeqCst)
}

#[allow(dead_code)] // only the Windows hook calls this; tests flip it anywhere
pub(crate) fn flip() -> bool {
    // fetch_xor returns the previous value; negate to get the new state.
    !BLOCKED.fetch_xor(true, Ordering::SeqCst)
}

/// Starts the guard thread once. No-op off Windows.
pub fn ensure_started() {
    #[cfg(windows)]
    imp::ensure_started();
}

/// Unhooks the keyboard hook, quits the message loop and joins the guard
/// thread. Required before the engine unloads this DLL. No-op off Windows
/// or when never started.
pub fn stop() {
    #[cfg(windows)]
    imp::stop();
}

#[cfg(windows)]
mod imp {
    use super::{blocked, flip};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
    use std::sync::{Mutex, OnceLock};

    type HWND = *mut c_void;
    type HDC = *mut c_void;

    const VK_F10: u32 = 0x79;
    const LLKHF_INJECTED: u32 = 0x10;
    const LLKHF_ALTDOWN: u32 = 0x20;
    const WH_KEYBOARD_LL: i32 = 13;
    const WM_KEYDOWN: usize = 0x0100;
    const WM_KEYUP: usize = 0x0101;
    const WM_SYSKEYDOWN: usize = 0x0104;
    const WM_SYSKEYUP: usize = 0x0105;
    const WM_PAINT: u32 = 0x000F;
    const WM_DESTROY: u32 = 0x0002;
    const WM_QUIT: u32 = 0x0012;
    const WS_POPUP: u32 = 0x8000_0000;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;
    const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
    const WS_EX_LAYERED: u32 = 0x0008_0000;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    const LWA_COLORKEY: u32 = 0x1;
    const SM_CXSCREEN: i32 = 0;
    const SM_CYSCREEN: i32 = 1;
    const SW_HIDE: i32 = 0;
    const SW_SHOWNOACTIVATE: i32 = 4;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const DT_CENTER: u32 = 0x0001;
    const DT_VCENTER: u32 = 0x0004;
    const DT_SINGLELINE: u32 = 0x0020;
    const COLORKEY: u32 = 0x00FF_00FF; // magenta, made transparent via LWA_COLORKEY
    const COLOR_BOX: u32 = 0x001C_1C1C;
    const COLOR_TEXT: u32 = 0x00FF_FFFF;

    static RUNNING: AtomicBool = AtomicBool::new(false);
    static THREAD_ID: AtomicU32 = AtomicU32::new(0);
    static THREAD: OnceLock<Mutex<Option<std::thread::JoinHandle<()>>>> = OnceLock::new();
    static OVERLAY: AtomicIsize = AtomicIsize::new(0);
    static HOOK: AtomicIsize = AtomicIsize::new(0);

    #[repr(C)]
    struct RawRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct RawPoint {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct RawMsg {
        hwnd: HWND,
        message: u32,
        _pad0: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        _pad1: u32,
        pt: RawPoint,
        _pad2: u32,
        lprivate: u32,
    }

    #[repr(C)]
    struct RawPaintStruct {
        hdc: HDC,
        erase: i32,
        paint: RawRect,
        _restore: i32,
        _inc_update: i32,
        _reserved: [u8; 32],
    }

    #[repr(C)]
    struct RawWndClass {
        style: u32,
        proc: Option<unsafe extern "system" fn(HWND, u32, usize, isize) -> isize>,
        cls_extra: i32,
        wnd_extra: i32,
        instance: *mut c_void,
        icon: *mut c_void,
        cursor: *mut c_void,
        background: *mut c_void,
        menu_name: *const u16,
        class_name: *const u16,
    }

    #[repr(C)]
    struct KbdHookStruct {
        vk_code: u32,
        _scan_code: u32,
        flags: u32,
        _time: u32,
        _extra: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
        fn GetCurrentThreadId() -> u32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterClassW(class: *const RawWndClass) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: HWND,
            menu: *mut c_void,
            instance: *mut c_void,
            param: *mut c_void,
        ) -> HWND;
        fn DefWindowProcW(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn ShowWindow(hwnd: HWND, command: i32) -> i32;
        fn SetWindowPos(
            hwnd: HWND,
            after: HWND,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        fn InvalidateRect(hwnd: HWND, rect: *const RawRect, erase: i32) -> i32;
        fn GetClientRect(hwnd: HWND, rect: *mut RawRect) -> i32;
        fn GetSystemMetrics(index: i32) -> i32;
        fn SetLayeredWindowAttributes(hwnd: HWND, color_key: u32, alpha: u8, flags: u32) -> i32;
        fn GetMessageW(msg: *mut RawMsg, hwnd: HWND, min: u32, max: u32) -> i32;
        fn TranslateMessage(msg: *const RawMsg) -> i32;
        fn DispatchMessageW(msg: *const RawMsg) -> isize;
        fn PostQuitMessage(code: i32);
        fn SetWindowsHookExW(
            id_hook: i32,
            proc: Option<unsafe extern "system" fn(i32, usize, isize) -> isize>,
            instance: *mut c_void,
            thread_id: u32,
        ) -> *mut c_void;
        fn CallNextHookEx(hook: *mut c_void, code: i32, wparam: usize, lparam: isize) -> isize;
        fn UnhookWindowsHookEx(hook: *mut c_void) -> i32;
        fn PostThreadMessageW(thread_id: u32, msg: u32, wparam: usize, lparam: isize) -> i32;
        fn DestroyWindow(hwnd: HWND) -> i32;
        fn UnregisterClassW(class_name: *const u16, instance: *mut c_void) -> i32;
        fn DrawTextW(hdc: HDC, text: *const u16, count: i32, rect: *mut RawRect, format: u32) -> i32;
        fn SetTextColor(hdc: HDC, color: u32) -> u32;
        fn SetBkMode(hdc: HDC, mode: i32) -> i32;
    }

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn BeginPaint(hwnd: HWND, paint: *mut RawPaintStruct) -> HDC;
        fn EndPaint(hwnd: HWND, paint: *const RawPaintStruct) -> i32;
        fn FillRect(hdc: HDC, rect: *const RawRect, brush: *mut c_void) -> i32;
        fn FrameRect(hdc: HDC, rect: *const RawRect, brush: *mut c_void) -> i32;
        fn CreateSolidBrush(color: u32) -> *mut c_void;
        fn DeleteObject(object: *mut c_void) -> i32;
        fn CreateFontW(
            height: i32,
            width: i32,
            escapement: i32,
            orientation: i32,
            weight: i32,
            italic: u32,
            underline: u32,
            strike_out: u32,
            charset: u32,
            out_precision: u32,
            clip_precision: u32,
            quality: u32,
            pitch_and_family: u32,
            face_name: *const u16,
        ) -> *mut c_void;
        fn SelectObject(hdc: HDC, object: *mut c_void) -> *mut c_void;
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn ensure_started() {
        if RUNNING.swap(true, Ordering::SeqCst) {
            return;
        }
        THREAD_ID.store(0, Ordering::SeqCst);
        match std::thread::Builder::new()
            .name("gmod-mcp-guard".into())
            .spawn(|| unsafe { thread_main() })
        {
            Ok(handle) => {
                *THREAD
                    .get_or_init(|| Mutex::new(None))
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(handle);
            }
            Err(_) => RUNNING.store(false, Ordering::SeqCst),
        }
    }

    pub fn stop() {
        let Some(handle) = THREAD.get().and_then(|thread| {
            thread.lock().unwrap_or_else(|e| e.into_inner()).take()
        }) else {
            RUNNING.store(false, Ordering::SeqCst);
            return;
        };

        let hook = HOOK.swap(0, Ordering::SeqCst) as *mut c_void;
        if !hook.is_null() {
            unsafe { UnhookWindowsHookEx(hook) };
        }
        if !handle.is_finished() {
            // The thread publishes its ID as its first action; wait briefly
            // for it so WM_QUIT never goes to a stale/recycled thread ID.
            let mut thread_id = THREAD_ID.load(Ordering::SeqCst);
            let mut waited_ms = 0;
            while thread_id == 0 && waited_ms < 2000 && !handle.is_finished() {
                std::thread::sleep(std::time::Duration::from_millis(1));
                thread_id = THREAD_ID.load(Ordering::SeqCst);
                waited_ms += 1;
            }
            if thread_id != 0 {
                unsafe { PostThreadMessageW(thread_id, WM_QUIT, 0, 0) };
            }
        }
        let _ = handle.join();
        RUNNING.store(false, Ordering::SeqCst);
    }

    unsafe fn thread_main() {
        THREAD_ID.store(GetCurrentThreadId(), Ordering::SeqCst);
        let instance = GetModuleHandleW(std::ptr::null());
        let class_name = wide("GmodMcpGuardOverlay");
        let class = RawWndClass {
            style: 0,
            proc: Some(wnd_proc),
            cls_extra: 0,
            wnd_extra: 0,
            instance,
            icon: std::ptr::null_mut(),
            cursor: std::ptr::null_mut(),
            background: std::ptr::null_mut(),
            menu_name: std::ptr::null(),
            class_name: class_name.as_ptr(),
        };
        RegisterClassW(&class);

        let width = GetSystemMetrics(SM_CXSCREEN);
        let height = GetSystemMetrics(SM_CYSCREEN);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            std::ptr::null(),
            WS_POPUP,
            0,
            0,
            width,
            height,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            eprintln!("[gmod-mcp] guard: no se pudo crear la ventana overlay");
            RUNNING.store(false, Ordering::SeqCst);
            return;
        }
        OVERLAY.store(hwnd as isize, Ordering::SeqCst);
        SetLayeredWindowAttributes(hwnd, COLORKEY, 0, LWA_COLORKEY);

        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), instance, 0);
        if hook.is_null() {
            eprintln!("[gmod-mcp] guard: no se pudo instalar el hook de teclado");
            DestroyWindow(hwnd);
            OVERLAY.store(0, Ordering::SeqCst);
            UnregisterClassW(class_name.as_ptr(), instance);
            RUNNING.store(false, Ordering::SeqCst);
            return;
        }
        HOOK.store(hook as isize, Ordering::SeqCst);
        set_overlay_visible(true);

        let mut msg = RawMsg {
            hwnd: std::ptr::null_mut(),
            message: 0,
            _pad0: 0,
            wparam: 0,
            lparam: 0,
            time: 0,
            _pad1: 0,
            pt: RawPoint { x: 0, y: 0 },
            _pad2: 0,
            lprivate: 0,
        };
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let hwnd = OVERLAY.load(Ordering::SeqCst) as HWND;
        if !hwnd.is_null() {
            DestroyWindow(hwnd);
            OVERLAY.store(0, Ordering::SeqCst);
        }
        UnregisterClassW(class_name.as_ptr(), instance);
        RUNNING.store(false, Ordering::SeqCst);
    }

    unsafe fn set_overlay_visible(visible: bool) {
        let hwnd = OVERLAY.load(Ordering::SeqCst) as HWND;
        if hwnd.is_null() {
            return;
        }
        if visible {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            // -1 == HWND_TOPMOST
            SetWindowPos(hwnd, -1isize as HWND, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            InvalidateRect(hwnd, std::ptr::null(), 1);
        } else {
            ShowWindow(hwnd, SW_HIDE);
        }
    }

    unsafe extern "system" fn hook_proc(code: i32, wparam: usize, lparam: isize) -> isize {
        if code >= 0
            && matches!(wparam, WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP)
        {
            let kb = &*(lparam as *const KbdHookStruct);
            let physical = kb.flags & LLKHF_INJECTED == 0;
            let alt_down = kb.flags & LLKHF_ALTDOWN != 0;
            if physical && alt_down && kb.vk_code == VK_F10 {
                if matches!(wparam, WM_KEYDOWN | WM_SYSKEYDOWN) {
                    flip();
                    set_overlay_visible(true); // repaint with the new state
                }
                return 1; // swallow Alt+F10 so the game never sees it
            }
        }
        CallNextHookEx(HOOK.load(Ordering::SeqCst) as *mut c_void, code, wparam, lparam)
    }

    unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> isize {
        match msg {
            WM_PAINT => {
                paint(hwnd);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    unsafe fn paint(hwnd: HWND) {
        let mut ps = std::mem::zeroed::<RawPaintStruct>();
        let hdc = BeginPaint(hwnd, &mut ps);

        let mut full = RawRect { left: 0, top: 0, right: 0, bottom: 0 };
        GetClientRect(hwnd, &mut full);
        let key_brush = CreateSolidBrush(COLORKEY);
        FillRect(hdc, &full, key_brush);
        DeleteObject(key_brush);

        let box_w = 560;
        let box_h = 150;
        let left = (full.right - box_w) / 2;
        let top = 12;
        let uniform = RawRect { left, top, right: left + box_w, bottom: top + box_h };
        let box_brush = CreateSolidBrush(COLOR_BOX);
        FillRect(hdc, &uniform, box_brush);
        let frame_brush = CreateSolidBrush(COLOR_TEXT);
        FrameRect(hdc, &uniform, frame_brush);
        DeleteObject(box_brush);
        DeleteObject(frame_brush);

        let face = wide("Segoe UI");
        let font = CreateFontW(-38, 0, 0, 0, 700, 0, 0, 0, 1, 0, 2, 4, 0, face.as_ptr());
        let previous = SelectObject(hdc, font);
        SetTextColor(hdc, COLOR_TEXT);
        SetBkMode(hdc, 1); // TRANSPARENT

        let mid = top + box_h / 2;
        let mut title_rect = RawRect { left, top, right: left + box_w, bottom: mid };
        let title = wide(if blocked() { "ENTRADA BLOQUEADA" } else { "ENTRADA LIBRE" });
        DrawTextW(hdc, title.as_ptr(), title.len() as i32 - 1, &mut title_rect, DT_CENTER | DT_SINGLELINE | DT_VCENTER);
        let mut hint_rect = RawRect { left, top: mid, right: left + box_w, bottom: top + box_h };
        let hint = wide(if blocked() {
            "Alt+F10 — desbloquear teclado y mouse"
        } else {
            "Alt+F10 — bloquear teclado y mouse"
        });
        DrawTextW(hdc, hint.as_ptr(), hint.len() as i32 - 1, &mut hint_rect, DT_CENTER | DT_SINGLELINE | DT_VCENTER);

        SelectObject(hdc, previous);
        DeleteObject(font);
        EndPaint(hwnd, &ps);
    }
}

#[cfg(test)]
mod tests {
    use super::flip;

    #[test]
    fn stop_without_start_is_a_noop() {
        super::stop();
        super::stop();
    }

    #[test]
    fn flip_toggles_the_block() {
        assert!(flip());
        assert!(!flip());
    }
}
