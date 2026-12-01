use crate::server::{APP_URL, Server};
use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use std::error::Error;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tao::dpi::{LogicalSize, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::windows::{IconExtWindows, WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Icon, WindowBuilder};
use url::Url;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MB_ICONERROR, MB_OK, MessageBoxW, SW_SHOWNORMAL,
};
use wry::{NewWindowResponse, WebContext, WebViewBuilder};

enum AppEvent {
    Menu(MenuEvent),
    PickDownloadDirectory,
}

pub fn run() -> Result<(), Box<dyn Error>> {
    crate::webview::ensure_runtime()?;
    let data =
        PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("找不到 Windows 本地应用数据目录。")?)
            .join("EH Web");
    let mut server = Some(Server::start(&data)?);
    let events = EventLoopBuilder::<AppEvent>::with_user_event().build();
    let event_proxy = events.create_proxy();
    let menu_proxy = event_proxy.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event| {
        let _ = menu_proxy.send_event(AppEvent::Menu(event));
    })));

    let window = WindowBuilder::new()
        .with_title("EH Web 桌面版")
        .with_window_icon(Some(Icon::from_resource(
            1,
            Some(PhysicalSize::new(32, 32)),
        )?))
        .with_taskbar_icon(Some(Icon::from_resource(
            1,
            Some(PhysicalSize::new(48, 48)),
        )?))
        .with_inner_size(LogicalSize::new(1200.0, 820.0))
        .with_min_inner_size(LogicalSize::new(560.0, 420.0))
        .with_visible(false)
        .build(&events)?;

    let home = MenuItem::with_id("home", "首页", true, None);
    let history = MenuItem::with_id("history", "阅读历史", true, None);
    let downloads = MenuItem::with_id("downloads", "下载管理", true, None);
    let tags = MenuItem::with_id("tags", "我的标签", true, None);
    let guide = MenuItem::with_id("guide", "搜索指引", true, None);
    let settings = MenuItem::with_id("settings", "管理", true, None);
    let about = MenuItem::with_id("about", "关于", true, None);
    let back = MenuItem::with_id("back", "后退", true, None);
    let reload = MenuItem::with_id("reload", "重新加载", true, None);
    let exit = MenuItem::with_id("exit", "退出", true, None);
    let menu = Menu::with_items(&[&Submenu::with_items(
        "应用",
        true,
        &[
            &home,
            &history,
            &downloads,
            &tags,
            &guide,
            &settings,
            &about,
            &PredefinedMenuItem::separator(),
            &back,
            &reload,
            &exit,
        ],
    )?])?;
    // The menu lives for the duration of the window's event loop.
    unsafe { menu.init_for_hwnd(window.hwnd() as _) }?;

    let mut context = WebContext::new(Some(data.join("WebView2")));
    let view = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(APP_URL)
        .with_background_color((31, 32, 38, 255))
        .with_devtools(false)
        .with_navigation_handler(|url| url.starts_with(APP_URL))
        .with_ipc_handler(move |request| {
            if request.uri().to_string().starts_with(APP_URL)
                && request.body() == "pick-download-directory"
            {
                let _ = event_proxy.send_event(AppEvent::PickDownloadDirectory);
            }
        })
        .with_new_window_req_handler(|url, _| {
            open_gallery_link(&url);
            NewWindowResponse::Deny
        })
        .build(&window)
        .map_err(|error| {
            format!("无法创建桌面窗口。请确认已安装 Microsoft Edge WebView2 Runtime。\n{error}")
        })?;

    window.set_visible(true);
    let mut resources = Some((view, context, menu, window));
    let interval = Duration::from_secs(1);
    let mut next_check = Instant::now() + interval;
    events.run(move |event, _, flow| {
        let now = Instant::now();
        let mut failed = false;
        if now >= next_check {
            failed = server.as_mut().is_some_and(Server::exited);
            next_check = now + interval;
        }
        let close_requested = matches!(
            event,
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            }
        ) || matches!(&event, Event::UserEvent(AppEvent::Menu(event)) if event.id.0 == "exit");
        if failed || close_requested {
            drop(resources.take());
            drop(server.take());
            if failed {
                show_error("本地网页服务已停止。请重新打开 EH Web 桌面版。");
            }
            *flow = ControlFlow::Exit;
            return;
        }
        *flow = ControlFlow::WaitUntil(next_check);
        if let (Event::UserEvent(event), Some((view, _, _, window))) = (event, &resources) {
            let AppEvent::Menu(event) = event else {
                if let Some(directory) = rfd::FileDialog::new()
                    .set_title("选择下载位置")
                    .set_parent(window)
                    .pick_folder()
                    && let Ok(value) = serde_json::to_string(&directory.to_string_lossy())
                {
                    let _ =
                        view.evaluate_script(&format!("window.setDownloadDirectory?.({value})"));
                }
                return;
            };
            let action = match event.id.0.as_str() {
                "home" => "location.hash = '#/list?type=home'",
                "history" => "location.hash = '#/history'",
                "downloads" => "location.hash = '#/downloads'",
                "tags" => "location.hash = '#/tags'",
                "guide" => "location.hash = '#/search-guide'",
                "settings" => "location.hash = '#/admin'",
                "about" => "location.hash = '#/about'",
                "back" => "history.back()",
                "reload" => "location.reload()",
                _ => return,
            };
            let _ = view.evaluate_script(action);
        }
    });
}

fn open_gallery_link(raw: &str) {
    let Ok(url) = Url::parse(raw) else { return };
    let approved_https = url.scheme() == "https"
        && match url.host_str() {
            Some("e-hentai.org" | "exhentai.org" | "ehwiki.org") => true,
            Some("github.com") => matches!(
                url.path(),
                "/AndyZhang32767/eh-web"
                    | "/xiaojieonly/Ehviewer_CN_SXJ"
                    | "/EhTagTranslation/Database"
            ),
            _ => false,
        };
    let local_access = matches!(url.scheme(), "http" | "https")
        && url.port().is_some()
        && url.path() == "/"
        && url.host().is_some_and(|host| match host {
            url::Host::Ipv4(address) => address.is_private(),
            _ => false,
        });
    if approved_https || local_access {
        let operation = wide("open");
        let target = wide(url.as_str());
        unsafe {
            ShellExecuteW(
                null_mut(),
                operation.as_ptr(),
                target.as_ptr(),
                null_mut(),
                null_mut(),
                SW_SHOWNORMAL,
            )
        };
    }
}

pub fn show_error(message: &str) {
    let message = wide(message);
    let title = wide("EH Web 桌面版");
    unsafe {
        MessageBoxW(
            null_mut(),
            message.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
