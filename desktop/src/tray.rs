use eh_web::DesktopControl;
use std::io;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, GWLP_USERDATA, GetCursorPos, GetSystemMetrics, GetWindowLongPtrW, HICON,
    IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, MF_SEPARATOR, MF_STRING, PostMessageW, RegisterClassW,
    RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON, SetForegroundWindow, SetWindowLongPtrW,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
    UnregisterClassW, WM_APP, WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL,
    WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
};

const WM_TRAYICON: u32 = WM_APP + 1;
const TRAY_ICON_ID: u32 = 1;
const MENU_SHOW: usize = 1;
const MENU_HIDE_LOCK: usize = 2;
const MENU_EXIT: usize = 3;
const CLASS_NAME: &str = "EhWebTrayMessageWindow";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    HideAndLock,
    Exit,
}

struct TrayState {
    taskbar_created: u32,
    nid: NOTIFYICONDATAW,
    window_visible: Arc<AtomicBool>,
    control: DesktopControl,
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
    pub fn new(
        window_visible: Arc<AtomicBool>,
        control: DesktopControl,
        on_action: impl Fn(TrayAction) + 'static,
    ) -> io::Result<Self> {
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
            window_visible,
            control,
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

fn menu_labels(language: &str) -> (&'static str, &'static str, &'static str) {
    match language {
        "zh-TW" => ("顯示主視窗", "最小化至系統匣並鎖定", "結束程式"),
        "en" => ("Show Window", "Minimize to Tray & Lock", "Exit"),
        _ => ("显示主窗口", "最小化到托盘并锁定", "退出程序"),
    }
}

unsafe fn show_context_menu(hwnd: HWND, state: &TrayState) {
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }
    let language = state.control.language();
    let (show_label, hide_label, exit_label) = menu_labels(&language);
    let visible = state.window_visible.load(Ordering::Relaxed);

    let show_w = wide(show_label);
    let hide_w = wide(hide_label);
    let exit_w = wide(exit_label);
    unsafe {
        AppendMenuW(menu, MF_STRING, MENU_SHOW, show_w.as_ptr());
        if visible {
            AppendMenuW(menu, MF_STRING, MENU_HIDE_LOCK, hide_w.as_ptr());
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, MENU_EXIT, exit_w.as_ptr());

        let mut pt: POINT = zeroed();
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);

        match cmd as usize {
            MENU_SHOW => (state.on_action)(TrayAction::Show),
            MENU_HIDE_LOCK => (state.on_action)(TrayAction::HideAndLock),
            MENU_EXIT => (state.on_action)(TrayAction::Exit),
            _ => {}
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
        if msg == WM_TRAYICON {
            let event = (lparam as u32) & 0xFFFF;
            match event {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => (state.on_action)(TrayAction::Show),
                WM_RBUTTONUP | WM_CONTEXTMENU => unsafe { show_context_menu(hwnd, state) },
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
