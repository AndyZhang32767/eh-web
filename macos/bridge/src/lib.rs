use eh_web::DesktopControl;
use std::ffi::{CStr, CString, c_char};
use std::io;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tokio::sync::oneshot;

pub struct EhServerHandle {
    shutdown: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    control: DesktopControl,
}

fn to_c_string(s: &str) -> *mut c_char {
    CString::new(s.replace('\0', ""))
        .unwrap_or_else(|_| CString::new("").unwrap())
        .into_raw()
}

unsafe fn set_error(err_out: *mut *mut c_char, msg: &str) {
    if !err_out.is_null() {
        unsafe {
            *err_out = to_c_string(msg);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn eh_server_start(
    data_dir: *const c_char,
    err_out: *mut *mut c_char,
) -> *mut EhServerHandle {
    if data_dir.is_null() {
        unsafe { set_error(err_out, "数据目录路径为空。") };
        return std::ptr::null_mut();
    }
    let raw = match unsafe { CStr::from_ptr(data_dir) }.to_str() {
        Ok(s) if !s.is_empty() => s,
        _ => {
            unsafe { set_error(err_out, "数据目录路径无效。") };
            return std::ptr::null_mut();
        }
    };
    let directory = PathBuf::from(raw).join("data");
    let (shutdown, stopped) = oneshot::channel();
    let (ready, startup) = mpsc::channel();
    let thread = match thread::Builder::new()
        .name("eh-web-server".into())
        .spawn(move || {
            let result = (|| {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()?;
                let result = runtime.block_on(eh_web::serve_desktop(
                    directory,
                    "127.0.0.1",
                    32178,
                    |_, control| {
                        let _ = ready.send(Ok(control));
                    },
                    async {
                        let _ = stopped.await;
                    },
                ));
                runtime.shutdown_timeout(Duration::from_secs(2));
                result.map_err(io::Error::other)
            })();
            if let Err(error) = result {
                let _ = ready.send(Err(error));
            }
        }) {
        Ok(t) => t,
        Err(error) => {
            unsafe { set_error(err_out, &format!("无法启动服务线程：{error}")) };
            return std::ptr::null_mut();
        }
    };

    let control = match startup.recv_timeout(Duration::from_secs(12)) {
        Ok(Ok(control)) => control,
        Ok(Err(error)) => {
            let _ = shutdown.send(());
            unsafe { set_error(err_out, &format!("网页服务启动失败：{error}")) };
            return std::ptr::null_mut();
        }
        Err(error) => {
            let _ = shutdown.send(());
            unsafe { set_error(err_out, &format!("网页服务未能启动：{error}")) };
            return std::ptr::null_mut();
        }
    };

    Box::into_raw(Box::new(EhServerHandle {
        shutdown: Some(shutdown),
        thread: Some(thread),
        control,
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn eh_server_stop(handle: *mut EhServerHandle) {
    if handle.is_null() {
        return;
    }
    let mut server = unsafe { Box::from_raw(handle) };
    if let Some(shutdown) = server.shutdown.take() {
        let _ = shutdown.send(());
    }
    if let Some(thread) = server.thread.take() {
        let _ = thread.join();
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn eh_server_exited(handle: *const EhServerHandle) -> bool {
    let Some(server) = (unsafe { handle.as_ref() }) else {
        return true;
    };
    server.thread.as_ref().is_none_or(JoinHandle::is_finished)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn eh_server_minimize_to_tray(handle: *const EhServerHandle) -> bool {
    let Some(server) = (unsafe { handle.as_ref() }) else {
        return false;
    };
    server.control.minimize_to_tray()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn eh_server_lock_desktop(handle: *const EhServerHandle) -> bool {
    let Some(server) = (unsafe { handle.as_ref() }) else {
        return false;
    };
    server.control.lock_desktop()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn eh_server_language(handle: *const EhServerHandle) -> *mut c_char {
    let Some(server) = (unsafe { handle.as_ref() }) else {
        return to_c_string("zh-CN");
    };
    to_c_string(&server.control.language())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn eh_server_tray_snapshot(handle: *const EhServerHandle) -> *mut c_char {
    let Some(server) = (unsafe { handle.as_ref() }) else {
        return to_c_string("{}");
    };
    let snapshot = server.control.tray_snapshot();
    let json = serde_json::to_string(&snapshot).unwrap_or_else(|_| "{}".to_string());
    to_c_string(&json)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn eh_server_clear_cache(
    handle: *const EhServerHandle,
    err_out: *mut *mut c_char,
) -> bool {
    let Some(server) = (unsafe { handle.as_ref() }) else {
        unsafe { set_error(err_out, "服务未运行。") };
        return false;
    };
    match server.control.clear_cache() {
        Ok(_) => true,
        Err(error) => {
            unsafe { set_error(err_out, &error.to_string()) };
            false
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn eh_server_revoke_all_sessions(handle: *const EhServerHandle) -> usize {
    let Some(server) = (unsafe { handle.as_ref() }) else {
        return 0;
    };
    server.control.revoke_all_sessions()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn eh_server_clear_all_shares(handle: *const EhServerHandle) -> usize {
    let Some(server) = (unsafe { handle.as_ref() }) else {
        return 0;
    };
    server.control.clear_all_shares()
}

#[unsafe(no_mangle)]
pub extern "C" fn eh_server_version() -> *mut c_char {
    to_c_string(env!("CARGO_PKG_VERSION"))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn eh_string_free(ptr: *mut c_char) {
    if !ptr.is_null() {
        unsafe {
            drop(CString::from_raw(ptr));
        }
    }
}
