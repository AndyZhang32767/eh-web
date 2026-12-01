use std::io;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::Duration;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

const INSTALLER: &str = include_str!("webview2.ps1");

pub fn ensure_runtime() -> io::Result<()> {
    if installed() {
        return Ok(());
    }
    let powershell = PathBuf::from(
        std::env::var_os("SystemRoot")
            .ok_or_else(|| io::Error::other("无法找到 Windows 系统目录。"))?,
    )
    .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let setup = Command::new(powershell)
        .args(["-NoProfile", "-NonInteractive", "-Command", INSTALLER])
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    if setup.status.success() {
        for _ in 0..8 {
            if installed() {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(500));
        }
    }
    let details = String::from_utf8_lossy(&setup.stderr);
    Err(io::Error::other(format!(
        "无法自动安装 Microsoft Edge WebView2 Runtime。请检查网络或从微软官网下载后重试。\n{}",
        details.trim()
    )))
}

fn installed() -> bool {
    wry::webview_version().is_ok_and(|version| !version.is_empty())
}
