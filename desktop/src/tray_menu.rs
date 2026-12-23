use crate::server::APP_URL;
use serde_json::Value;
use std::error::Error;
use std::mem::{size_of, zeroed};
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event_loop::{EventLoopProxy, EventLoopWindowTarget};
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Window, WindowBuilder};
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SetForegroundWindow};
use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder};

const MENU_WIDTH: f64 = 320.0;
const MENU_HEIGHT: f64 = 357.0;

pub struct TrayMenu {
    pub window: Window,
    view: WebView,
}

impl TrayMenu {
    pub fn new<T: 'static>(
        events: &EventLoopWindowTarget<T>,
        context: &mut WebContext,
        proxy: EventLoopProxy<T>,
        map_ipc: impl Fn(&str) -> Option<T> + 'static,
    ) -> Result<Self, Box<dyn Error>> {
        let window = WindowBuilder::new()
            .with_title("Eh Web Tray Menu")
            .with_decorations(false)
            .with_resizable(false)
            .with_always_on_top(true)
            .with_skip_taskbar(true)
            .with_inner_size(LogicalSize::new(MENU_WIDTH, MENU_HEIGHT))
            .with_visible(false)
            .build(events)?;

        let preference = DWMWCP_ROUND;
        unsafe {
            let _ = DwmSetWindowAttribute(
                window.hwnd() as _,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&preference as *const _) as *const _,
                size_of::<i32>() as u32,
            );
        }

        // Bypass the old unversioned page cached by earlier WebView2 releases.
        let tray_url = format!("{APP_URL}tray.html?v={}", env!("CARGO_PKG_VERSION"));
        let view = WebViewBuilder::new_with_web_context(context)
            .with_url(&tray_url)
            .with_background_color((28, 27, 32, 255))
            .with_devtools(false)
            .with_navigation_handler(|url| url.starts_with(APP_URL))
            .with_ipc_handler(move |request| {
                if !request.uri().to_string().starts_with(APP_URL) {
                    return;
                }
                if let Some(event) = map_ipc(request.body().as_str()) {
                    let _ = proxy.send_event(event);
                }
            })
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .build(&window)?;

        Ok(Self { window, view })
    }

    pub fn show_at(&self, cursor_x: i32, cursor_y: i32, snapshot: &Value) {
        if let Ok(payload) = serde_json::to_string(snapshot) {
            let _ = self
                .view
                .evaluate_script(&format!("window.updateTrayMenu?.({payload})"));
        }

        let scale = self.window.scale_factor();
        let size = self.window.outer_size();
        let w = if size.width > 0 {
            size.width as i32
        } else {
            (MENU_WIDTH * scale).round() as i32
        };
        let h = if size.height > 0 {
            size.height as i32
        } else {
            (MENU_HEIGHT * scale).round() as i32
        };
        let margin = (8.0 * scale).round() as i32;

        let (x, y) = clamp_to_monitor(cursor_x, cursor_y, w, h, margin);
        self.window.set_outer_position(PhysicalPosition::new(x, y));
        self.window.set_visible(true);
        self.window.set_focus();
        unsafe { SetForegroundWindow(self.window.hwnd() as _) };
    }

    pub fn resize_height(&self, height: f64) {
        let clamped = height.clamp(200.0, 640.0);
        let pixels = (clamped * self.window.scale_factor()).round() as u32;
        if self.window.inner_size().height != pixels {
            self.window.set_inner_size(LogicalSize::new(MENU_WIDTH, clamped));
        }
    }

    pub fn is_foreground(&self) -> bool {
        unsafe { GetForegroundWindow() == self.window.hwnd() as _ }
    }

    pub fn hide(&self) {
        self.window.set_visible(false);
    }

    pub fn reload(&self) {
        let _ = self.view.evaluate_script("location.reload()");
    }
}

fn clamp_to_monitor(cursor_x: i32, cursor_y: i32, w: i32, h: i32, margin: i32) -> (i32, i32) {
    let pt = POINT {
        x: cursor_x,
        y: cursor_y,
    };
    let mut info: MONITORINFO = unsafe { zeroed() };
    info.cbSize = size_of::<MONITORINFO>() as u32;
    let monitor = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    let ok = !monitor.is_null() && unsafe { GetMonitorInfoW(monitor, &mut info) } != 0;
    if !ok {
        return ((cursor_x - w).max(0), (cursor_y - h - margin).max(0));
    }
    let work = info.rcWork;
    let x = if cursor_x + w <= work.right - margin {
        cursor_x
    } else {
        cursor_x - w
    }
    .clamp(work.left + margin, (work.right - w - margin).max(work.left));

    let y = if cursor_y - h - margin >= work.top + margin {
        cursor_y - h - margin
    } else {
        cursor_y + margin
    }
    .clamp(work.top + margin, (work.bottom - h - margin).max(work.top));

    (x, y)
}
