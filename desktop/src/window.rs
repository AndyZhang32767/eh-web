use crate::{
    login::LoginWindow,
    server::{APP_URL, Server},
    tray::{TrayAction, TrayIcon},
    tray_menu::TrayMenu,
};
use eh_web::DesktopControl;
use std::error::Error;
use std::path::PathBuf;
use std::ptr::null_mut;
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
    PickDownloadDirectory,
    OpenPluginDirectory,
    OpenGalleryLink(String),
    OpenWebLogin(String),
    CancelWebLogin,
    TrayShow,
    TrayOpenMenu(i32, i32),
    TrayHide,
    TrayResize(f64),
    TrayClearCache,
    TrayCloseConnections,
    TrayDeleteShares,
    TrayRestartServer,
    Exit,
}

fn localized(control: &DesktopControl, cn: &'static str, tw: &'static str, en: &'static str) -> &'static str {
    match control.language().as_str() {
        "en" => en,
        "zh-TW" => tw,
        _ => cn,
    }
}

pub fn run() -> Result<(), Box<dyn Error>> {
    crate::webview::ensure_runtime()?;
    let data =
        PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("找不到 Windows 本地应用数据目录。")?)
            .join("EH Web");
    let server = Server::start(&data)?;
    let mut control = server.control();
    let mut server = Some(server);
    let events = EventLoopBuilder::<AppEvent>::with_user_event().build();
    let event_proxy = events.create_proxy();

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

    let mut context = WebContext::new(Some(data.join("WebView2")));
    let ipc_proxy = event_proxy.clone();
    let link_proxy = event_proxy.clone();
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
                "open-plugin-directory" => AppEvent::OpenPluginDirectory,
                "cancel-web-login" => AppEvent::CancelWebLogin,
                "exit-app" => AppEvent::Exit,
                message => {
                    let Some(proxy) = message.strip_prefix("open-web-login:") else { return };
                    AppEvent::OpenWebLogin(proxy.to_owned())
                }
            };
            let _ = ipc_proxy.send_event(event);
        })
        .with_new_window_req_handler(move |url, _| {
            let _ = link_proxy.send_event(AppEvent::OpenGalleryLink(url.to_string()));
            NewWindowResponse::Deny
        })
        .build(&window)
        .map_err(|error| {
            format!("无法创建桌面窗口。请确认已安装 Microsoft Edge WebView2 Runtime。\n{error}")
        })?;

    let tray_menu = TrayMenu::new(&events, &mut context, event_proxy.clone(), |msg| match msg {
        "tray-open-main" => Some(AppEvent::TrayShow),
        "tray-clear-cache" => Some(AppEvent::TrayClearCache),
        "tray-close-connections" => Some(AppEvent::TrayCloseConnections),
        "tray-delete-shares" => Some(AppEvent::TrayDeleteShares),
        "tray-restart-server" => Some(AppEvent::TrayRestartServer),
        "tray-exit" => Some(AppEvent::Exit),
        "tray-hide" => Some(AppEvent::TrayHide),
        other => other
            .strip_prefix("tray-resize:")
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|height| height.is_finite())
            .map(AppEvent::TrayResize),
    })
    .ok();

    window.set_visible(true);
    let tray_proxy = event_proxy.clone();
    let mut tray = TrayIcon::new(move |action| {
        let ev = match action {
            TrayAction::Show => AppEvent::TrayShow,
            TrayAction::OpenMenu(x, y) => AppEvent::TrayOpenMenu(x, y),
        };
        let _ = tray_proxy.send_event(ev);
    })
    .ok();

    let mut resources = Some((view, tray_menu, context, window));
    let interval = Duration::from_secs(1);
    let mut next_check = Instant::now() + interval;
    let mut login: Option<LoginWindow> = None;
    let mut next_login_check = Instant::now();
    let mut next_menu_check = Instant::now();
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
                if let Some((_, Some(menu), _, _)) = &resources
                    && menu.window.id() == *window_id
                {
                    menu.hide();
                }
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
        let explicit_exit = matches!(&event, Event::UserEvent(AppEvent::Exit));
        let minimize_on_close =
            main_close && tray.is_some() && server.as_ref().is_some_and(Server::minimize_to_tray);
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
        if minimize_on_close {
            drop(login.take());
            if let Some(srv) = &server {
                srv.lock_desktop();
            }
            if let Some((view, menu, _, window)) = &resources {
                if let Some(menu) = menu {
                    menu.hide();
                }
                window.set_visible(false);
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
                                &control,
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
                            &control,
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
        if let (Event::UserEvent(event), Some((view, menu, _, window))) = (event, &resources) {
            match event {
                AppEvent::PickDownloadDirectory => {
                    if let Some(directory) = rfd::FileDialog::new()
                        .set_title(localized(
                            &control,
                            "选择下载位置",
                            "選擇下載位置",
                            "Choose download folder",
                        ))
                        .set_parent(window)
                        .pick_folder()
                        && let Ok(value) = serde_json::to_string(&directory.to_string_lossy())
                    {
                        let _ = view
                            .evaluate_script(&format!("window.setDownloadDirectory?.({value})"));
                    }
                }
                AppEvent::OpenGalleryLink(url) => open_gallery_link(&control, &url),
                AppEvent::OpenPluginDirectory => {
                    let dir = eh_web::plugins::default_plugin_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    let operation = wide("open");
                    let target = wide(&dir.to_string_lossy());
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
                AppEvent::OpenWebLogin(proxy) => {
                    if let Some(popup) = &login {
                        popup.window.set_minimized(false);
                        popup.window.set_focus();
                    } else {
                        let title = localized(
                            &control,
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
                                    &control,
                                    "无法打开 Web 登录窗口。",
                                    "無法開啟網頁登入視窗。",
                                    "Could not open the web sign-in window.",
                                );
                                show_error(&format!("{message}\n{error}"));
                            }
                        }
                    }
                }
                AppEvent::CancelWebLogin => {
                    drop(login.take());
                }
                AppEvent::TrayShow => {
                    if let Some(menu) = menu {
                        menu.hide();
                    }
                    window.set_visible(true);
                    window.set_minimized(false);
                    window.set_focus();
                    unsafe { SetForegroundWindow(window.hwnd() as _) };
                    let _ = view.evaluate_script("document.getElementById('gatePw')?.focus()");
                }
                AppEvent::TrayOpenMenu(x, y) => {
                    if let Some(menu) = menu {
                        let snapshot = control.tray_snapshot();
                        menu.show_at(x, y, &snapshot);
                        // Allow the shell to finish handing foreground activation to the popup.
                        next_menu_check = Instant::now() + Duration::from_millis(150);
                    }
                }
                AppEvent::TrayHide => {
                    if let Some(menu) = menu {
                        menu.hide();
                    }
                }
                AppEvent::TrayResize(height) => {
                    if let Some(menu) = menu {
                        menu.resize_height(height);
                    }
                }
                AppEvent::TrayClearCache => {
                    if let Some(menu) = menu {
                        menu.hide();
                    }
                    if let Err(error) = control.clear_cache() {
                        show_error(&error.to_string());
                    }
                }
                AppEvent::TrayCloseConnections => {
                    if let Some(menu) = menu {
                        menu.hide();
                    }
                    let _ = control.revoke_all_sessions();
                    let _ = view.evaluate_script("window.lockEhWeb?.()");
                }
                AppEvent::TrayDeleteShares => {
                    if let Some(menu) = menu {
                        menu.hide();
                    }
                    let _ = control.clear_all_shares();
                }
                AppEvent::TrayRestartServer => {
                    if let Some(menu) = menu {
                        menu.hide();
                    }
                    drop(login.take());
                    if let Some(old_server) = server.take() {
                        old_server.stop();
                    }
                    match Server::start(&data) {
                        Ok(new_server) => {
                            control = new_server.control();
                            server = Some(new_server);
                            let _ = view.evaluate_script("location.reload()");
                            if let Some(menu) = menu {
                                menu.reload();
                            }
                        }
                        Err(error) => {
                            show_error(&format!("重启本地网页服务失败：{error}"));
                            drop(tray.take());
                            drop(resources.take());
                            *flow = ControlFlow::Exit;
                        }
                    }
                }
                AppEvent::Exit => {}
            }
        }
        // WebView2 can take keyboard focus from its host without deactivating the popup.
        if let Some((_, Some(menu), _, _)) = &resources
            && menu.window.is_visible()
            && let ControlFlow::WaitUntil(deadline) = flow
        {
            if now >= next_menu_check {
                if !menu.is_foreground() {
                    menu.hide();
                    return;
                }
                next_menu_check = now + Duration::from_millis(80);
            }
            *deadline = (*deadline).min(next_menu_check);
        }
    });
}

fn open_gallery_link(control: &DesktopControl, raw: &str) {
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
            Some(host) if url.username().is_empty() && url.password().is_none() && url.port().is_none() =>
                control.provider_link_host(host),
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
