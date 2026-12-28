use std::cell::Cell;
use std::io;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, GWLP_USERDATA, GetCursorPos,
    GetSystemMetrics, GetWindowLongPtrW, HICON, IMAGE_ICON, KillTimer, LR_DEFAULTCOLOR,
    LoadImageW, RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON, SetTimer,
    SetWindowLongPtrW, UnregisterClassW, WM_APP, WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
    WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_OVERLAPPED,
};

const WM_TRAYICON: u32 = WM_APP + 1;
const TRAY_ICON_ID: u32 = 1;
const TIMER_SINGLE_CLICK: usize = 1;
const CLASS_NAME: &str = "EhWebTrayMessageWindow";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    OpenMenu(i32, i32),
}

struct TrayState {
    taskbar_created: u32,
    nid: NOTIFYICONDATAW,
    pending_pos: Cell<(i32, i32)>,
    suppress_next_lbutton_up: Cell<bool>,
    on_action: Box<dyn Fn(TrayAction)>,
}

pub struct TrayIcon {
    hwnd: HWND,
    hicon: HICON,
    nid: NOTIFYICONDATAW,
    state: *mut TrayState,
    class_name: Vec<u16>,
}

impl TrayIcon {
    pub fn new(on_action: impl Fn(TrayAction) + 'static) -> io::Result<Self> {
        let class_name = wide(CLASS_NAME);
        let hinstance = unsafe { GetModuleHandleW(null()) };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(tray_wnd_proc),
            hInstance: hinstance,
            lpszClassName: class_name.as_ptr(),
            ..unsafe { zeroed() }
        };
        unsafe { RegisterClassW(&wc) };

        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_name.as_ptr(),
                wide("Eh Web Tray").as_ptr(),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                hinstance,
                null(),
            )
        };
        if hwnd.is_null() {
            return Err(io::Error::last_os_error());
        }

        let cx = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
        let cy = unsafe { GetSystemMetrics(SM_CYSMICON) }.max(16);
        let hicon = unsafe {
            LoadImageW(
                hinstance,
                1usize as *const u16,
                IMAGE_ICON,
                cx,
                cy,
                LR_DEFAULTCOLOR,
            ) as HICON
        };
        if hicon.is_null() {
            unsafe { DestroyWindow(hwnd) };
            return Err(io::Error::last_os_error());
        }

        let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ICON_ID;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAYICON;
        nid.hIcon = hicon;
        let tip = wide("Eh Web 控制台");
        let len = tip.len().min(nid.szTip.len());
        nid.szTip[..len].copy_from_slice(&tip[..len]);
        if let Some(last) = nid.szTip.last_mut() {
            *last = 0;
        }

        let taskbar_created = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
        let state = Box::into_raw(Box::new(TrayState {
            taskbar_created,
            nid,
            pending_pos: Cell::new((0, 0)),
            suppress_next_lbutton_up: Cell::new(false),
            on_action: Box::new(on_action),
        }));
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize) };

        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
        if added == 0 {
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(state));
                DestroyWindow(hwnd);
                DestroyIcon(hicon);
            }
            return Err(io::Error::other("无法创建系统托盘图标"));
        }

        Ok(Self {
            hwnd,
            hicon,
            nid,
            state,
            class_name,
        })
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        unsafe {
            KillTimer(self.hwnd, TIMER_SINGLE_CLICK);
            Shell_NotifyIconW(NIM_DELETE, &self.nid);
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            DestroyWindow(self.hwnd);
            DestroyIcon(self.hicon);
            let hinstance = GetModuleHandleW(null());
            UnregisterClassW(self.class_name.as_ptr(), hinstance);
            if !self.state.is_null() {
                drop(Box::from_raw(self.state));
                self.state = null_mut();
            }
        }
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const TrayState;
    if !ptr.is_null() {
        let state = unsafe { &*ptr };
        if msg == WM_TIMER && wparam == TIMER_SINGLE_CLICK {
            unsafe { KillTimer(hwnd, TIMER_SINGLE_CLICK) };
            let (x, y) = state.pending_pos.get();
            (state.on_action)(TrayAction::OpenMenu(x, y));
            return 0;
        }
        if msg == WM_TRAYICON {
            let event = (lparam as u32) & 0xFFFF;
            match event {
                WM_LBUTTONUP => {
                    if state.suppress_next_lbutton_up.replace(false) {
                        return 0;
                    }
                    let mut pt: POINT = unsafe { zeroed() };
                    unsafe { GetCursorPos(&mut pt) };
                    state.pending_pos.set((pt.x, pt.y));
                    let delay = unsafe { GetDoubleClickTime() }.clamp(160, 260);
                    unsafe { SetTimer(hwnd, TIMER_SINGLE_CLICK, delay, None) };
                }
                WM_LBUTTONDBLCLK => {
                    unsafe { KillTimer(hwnd, TIMER_SINGLE_CLICK) };
                    state.suppress_next_lbutton_up.set(true);
                    (state.on_action)(TrayAction::Show);
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    unsafe { KillTimer(hwnd, TIMER_SINGLE_CLICK) };
                    let mut pt: POINT = unsafe { zeroed() };
                    unsafe { GetCursorPos(&mut pt) };
                    (state.on_action)(TrayAction::OpenMenu(pt.x, pt.y));
                }
                _ => {}
            }
            return 0;
        }
        if state.taskbar_created != 0 && msg == state.taskbar_created {
            unsafe { Shell_NotifyIconW(NIM_ADD, &state.nid) };
            return 0;
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
