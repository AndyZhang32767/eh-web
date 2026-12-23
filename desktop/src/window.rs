use crate::{
    login::LoginWindow,
    server::{APP_URL, Server},
    tray::{TrayAction, TrayIcon},
};
use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use std::error::Error;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tao::dpi::{LogicalSize, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::windows::{IconExtWindows, WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Icon, WindowBuilder};
use url::Url;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MB_ICONERROR, MB_OK, MessageBoxW, SW_SHOWNORMAL, SetForegroundWindow,
};
use wry::{NewWindowResponse, WebContext, WebViewBuilder};

enum AppEvent {
    Menu(MenuEvent),
    PickDownloadDirectory,
    OpenWebLogin(String),
    CancelWebLogin,
    TrayShow,
    TrayHideAndLock,
    Exit,
}

pub fn run() -> Result<(), Box<dyn Error>> {
    crate::webview::ensure_runtime()?;
    let data =
        PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("找不到 Windows 本地应用数据目录。")?)
            .join("EH Web");
    let server = Server::start(&data)?;
    let control = server.control();
    let mut server = Some(server);
    let events = EventLoopBuilder::<AppEvent>::with_user_event().build();
    let event_proxy = events.create_proxy();
    let menu_proxy = event_proxy.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event| {
        let _ = menu_proxy.send_event(AppEvent::Menu(event));
    })));

    let window = WindowBuilder::new()
        .with_title("Eh Web 控制台")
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
    let hide_to_tray = MenuItem::with_id("tray", "最小化到托盘并锁定", true, None);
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
            &PredefinedMenuItem::separator(),
            &hide_to_tray,
            &exit,
        ],
    )?])?;
    // The menu lives for the duration of the window's event loop.
    unsafe { menu.init_for_hwnd(window.hwnd() as _) }?;

    let mut context = WebContext::new(Some(data.join("WebView2")));
    let ipc_proxy = event_proxy.clone();
    let view = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(APP_URL)
        .with_background_color((31, 32, 38, 255))
        .with_devtools(false)
        .with_navigation_handler(|url| url.starts_with(APP_URL))
        .with_initialization_script(
            "if (window.top === window && location.origin === 'http://127.0.0.1:32178') window.ehDesktopWebLogin = true;",
        )
        .with_ipc_handler(move |request| {
            if !request.uri().to_string().starts_with(APP_URL) {
                return;
            }
            let event = match request.body().as_str() {
                "pick-download-directory" => AppEvent::PickDownloadDirectory,
                "cancel-web-login" => AppEvent::CancelWebLogin,
                "exit-app" => AppEvent::Exit,
                message => {
                    let Some(proxy) = message.strip_prefix("open-web-login:") else { return };
                    AppEvent::OpenWebLogin(proxy.to_owned())
                }
            };
            let _ = ipc_proxy.send_event(event);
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
    let window_visible = Arc::new(AtomicBool::new(true));
    let tray_proxy = event_proxy.clone();
    let mut tray = server.as_ref().and_then(|srv| {
        TrayIcon::new(window_visible.clone(), srv.control(), move |action| {
            let ev = match action {
                TrayAction::Show => AppEvent::TrayShow,
                TrayAction::HideAndLock => AppEvent::TrayHideAndLock,
                TrayAction::Exit => AppEvent::Exit,
            };
            let _ = tray_proxy.send_event(ev);
        })
        .ok()
    });
    let localized = move |cn: &'static str, tw: &'static str, en: &'static str| {
        match control.language().as_str() {
            "en" => en,
            "zh-TW" => tw,
            _ => cn,
        }
    };
    let mut resources = Some((view, context, menu, window));
    let interval = Duration::from_secs(1);
    let mut next_check = Instant::now() + interval;
    let mut login: Option<LoginWindow> = None;
    let mut next_login_check = Instant::now();
    events.run(move |event, target, flow| {
        let now = Instant::now();
        let mut failed = false;
        if now >= next_check {
            failed = server.as_mut().is_some_and(Server::exited);
            next_check = now + interval;
        }
        let main_close = match &event {
            Event::WindowEvent {
                window_id,
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if login
                    .as_ref()
                    .is_some_and(|popup| popup.window.id() == *window_id)
                {
                    drop(login.take());
                }
                resources
                    .as_ref()
                    .is_some_and(|(_, _, _, window)| window.id() == *window_id)
            }
            _ => false,
        };
        let explicit_exit = matches!(&event, Event::UserEvent(AppEvent::Exit))
            || matches!(&event, Event::UserEvent(AppEvent::Menu(event)) if event.id.0 == "exit");
        let minimize_on_close =
            main_close && tray.is_some() && server.as_ref().is_some_and(Server::minimize_to_tray);
        let hide_and_lock = tray.is_some()
            && (minimize_on_close
                || matches!(&event, Event::UserEvent(AppEvent::TrayHideAndLock))
                || matches!(&event, Event::UserEvent(AppEvent::Menu(event)) if event.id.0 == "tray"));
        if failed || explicit_exit || (main_close && !minimize_on_close) {
            drop(tray.take());
            drop(login.take());
            drop(resources.take());
            drop(server.take());
            if failed {
                show_error("本地网页服务已停止。请重新打开 Eh Web 控制台。");
            }
            *flow = ControlFlow::Exit;
            return;
        }
        *flow = ControlFlow::WaitUntil(next_check);
        if hide_and_lock {
            drop(login.take());
            if let Some(srv) = &server {
                srv.lock_desktop();
            }
            if let Some((view, _, _, window)) = &resources {
                window.set_visible(false);
                window_visible.store(false, Ordering::Relaxed);
                let _ = view.evaluate_script("window.lockEhWeb?.()");
            }
            return;
        }
        if let Some(popup) = &login {
            if now >= next_login_check {
                next_login_check = now + Duration::from_millis(600);
                match popup.session() {
                    Ok(Some(cookies)) => {
                        drop(login.take());
                        if let Some((view, _, _, _)) = &resources
                            && view
                                .evaluate_script(&format!("window.completeEhWebLogin?.({cookies})"))
                                .is_err()
                        {
                            show_error(localized(
                                "未能将登录结果传回主窗口，请重试。",
                                "無法將登入結果傳回主視窗，請重試。",
                                "Could not send the sign-in result to the main window. Try again.",
                            ));
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        drop(login.take());
                        let message = localized(
                            "无法读取登录会话。",
                            "無法讀取登入工作階段。",
                            "Could not read the sign-in session.",
                        );
                        show_error(&format!("{message}\n{error}"));
                    }
                }
            }
            if login.is_some() {
                *flow = ControlFlow::WaitUntil(next_check.min(next_login_check));
            }
        }
        if let (Event::UserEvent(event), Some((view, _, _, window))) = (event, &resources) {
            let event = match event {
                AppEvent::Menu(event) => event,
                AppEvent::PickDownloadDirectory => {
                    if let Some(directory) = rfd::FileDialog::new()
                        .set_title(localized("选择下载位置", "選擇下載位置", "Choose download folder"))
                        .set_parent(window)
                        .pick_folder()
                        && let Ok(value) = serde_json::to_string(&directory.to_string_lossy())
                    {
                        let _ = view
                            .evaluate_script(&format!("window.setDownloadDirectory?.({value})"));
                    }
                    return;
                }
                AppEvent::OpenWebLogin(proxy) => {
                    if let Some(popup) = &login {
                        popup.window.set_minimized(false);
                        popup.window.set_focus();
                    } else {
                        let title = localized(
                            "E-Hentai Web 登录",
                            "E-Hentai 網頁登入",
                            "E-Hentai web sign-in",
                        );
                        match LoginWindow::open(target, window, &proxy, title) {
                            Ok(popup) => {
                                login = Some(popup);
                                next_login_check = Instant::now() + Duration::from_millis(600);
                                *flow = ControlFlow::WaitUntil(next_check.min(next_login_check));
                            }
                            Err(error) => {
                                let message = localized(
                                    "无法打开 Web 登录窗口。",
                                    "無法開啟網頁登入視窗。",
                                    "Could not open the web sign-in window.",
                                );
                                show_error(&format!("{message}\n{error}"));
                            }
                        }
                    }
                    return;
                }
                AppEvent::CancelWebLogin => {
                    drop(login.take());
                    return;
                }
                AppEvent::TrayShow => {
                    window.set_visible(true);
                    window.set_minimized(false);
                    window.set_focus();
                    unsafe { SetForegroundWindow(window.hwnd() as _) };
                    window_visible.store(true, Ordering::Relaxed);
                    let _ = view.evaluate_script("document.getElementById('gatePw')?.focus()");
                    return;
                }
                AppEvent::TrayHideAndLock | AppEvent::Exit => return,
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
            Some("e-hentai.org" | "exhentai.org" | "nhentai.net" | "ehwiki.org") => true,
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
    let title = wide("Eh Web 控制台");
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
