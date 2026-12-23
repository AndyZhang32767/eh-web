#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod login;
#[cfg(windows)]
mod server;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod tray_menu;
#[cfg(windows)]
mod webview;
#[cfg(windows)]
mod window;

#[cfg(windows)]
fn main() {
    if let Err(error) = window::run() {
        window::show_error(&format!("{error:#}"));
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("EH Web 桌面版目前支持 Windows。");
    std::process::exit(1);
}
