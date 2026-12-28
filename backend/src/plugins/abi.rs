//! Safe Win32 DLL loader & C-ABI v1 FFI wrapper for EH Web Provider plugins.

use crate::{Error, Result, error};
use serde_json::Value;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;

pub const EXPECTED_ABI_VERSION: u32 = 1;

type AbiVersionFn = unsafe extern "C" fn() -> u32;
type ManifestFn = unsafe extern "C" fn() -> *mut c_char;
type InvokeFn = unsafe extern "C" fn(*const c_char) -> *mut c_char;
type FreeFn = unsafe extern "C" fn(*mut c_char);
type ShutdownFn = unsafe extern "C" fn();

#[cfg(windows)]
mod win32 {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
        pub fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const i8) -> *mut c_void;
        pub fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
        pub fn GetLastError() -> u32;
    }
}

pub struct LoadedLibrary {
    #[cfg(windows)]
    handle: *mut c_void,
    manifest_fn: ManifestFn,
    invoke_fn: InvokeFn,
    free_fn: FreeFn,
    shutdown_fn: Option<ShutdownFn>,
}

// Win32 HMODULE + exported function pointers are thread-safe to invoke across threads.
unsafe impl Send for LoadedLibrary {}
unsafe impl Sync for LoadedLibrary {}

impl LoadedLibrary {
    #[cfg(windows)]
    pub fn load(path: &Path) -> Result<Self> {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe { win32::LoadLibraryW(wide.as_ptr()) };
        if handle.is_null() {
            let code = unsafe { win32::GetLastError() };
            return Err(error(
                500,
                format!("无法加载插件 DLL ({})，Win32 错误码：{code}", path.display()),
            ));
        }

        let load_sym = |name: &[u8]| -> Result<*mut c_void> {
            let ptr = unsafe { win32::GetProcAddress(handle, name.as_ptr() as *const i8) };
            if ptr.is_null() {
                let sym = String::from_utf8_lossy(&name[..name.len().saturating_sub(1)]);
                return Err(error(500, format!("插件缺少导出符号：{sym}")));
            }
            Ok(ptr)
        };

        let result = (|| -> Result<Self> {
            let abi_ptr = load_sym(b"eh_plugin_abi_version\0")?;
            let abi_fn: AbiVersionFn = unsafe { std::mem::transmute(abi_ptr) };
            let abi_ver = unsafe { abi_fn() };
            if abi_ver != EXPECTED_ABI_VERSION {
                return Err(error(
                    500,
                    format!(
                        "插件 ABI 版本不兼容：期望 v{EXPECTED_ABI_VERSION}，实际 v{abi_ver}"
                    ),
                ));
            }
            let manifest_fn: ManifestFn =
                unsafe { std::mem::transmute(load_sym(b"eh_plugin_manifest\0")?) };
            let invoke_fn: InvokeFn =
                unsafe { std::mem::transmute(load_sym(b"eh_plugin_invoke\0")?) };
            let free_fn: FreeFn = unsafe { std::mem::transmute(load_sym(b"eh_plugin_free\0")?) };
            let shutdown_ptr = unsafe {
                win32::GetProcAddress(handle, b"eh_plugin_shutdown\0".as_ptr() as *const i8)
            };
            let shutdown_fn = if shutdown_ptr.is_null() {
                None
            } else {
                Some(unsafe { std::mem::transmute::<*mut c_void, ShutdownFn>(shutdown_ptr) })
            };
            Ok(Self {
                handle,
                manifest_fn,
                invoke_fn,
                free_fn,
                shutdown_fn,
            })
        })();

        if result.is_err() {
            unsafe {
                win32::FreeLibrary(handle);
            }
        }
        result
    }

    #[cfg(not(windows))]
    pub fn load(_path: &Path) -> Result<Self> {
        Err(error(501, "当前平台不支持 Windows DLL 插件加载"))
    }

    pub fn manifest(&self) -> Result<Value> {
        let ptr = unsafe { (self.manifest_fn)() };
        if ptr.is_null() {
            return Err(error(500, "插件 manifest 返回空指针"));
        }
        let text = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned();
        unsafe { (self.free_fn)(ptr) };
        serde_json::from_str(&text)
            .map_err(|e| error(500, format!("插件 manifest JSON 格式无效：{e}")))
    }

    pub fn invoke(&self, req: &Value) -> Result<Value> {
        let req_str = req.to_string();
        let c_req = CString::new(req_str.replace('\0', ""))
            .map_err(|_| error(400, "插件请求包含非法空字节"))?;
        let ptr = unsafe { (self.invoke_fn)(c_req.as_ptr()) };
        if ptr.is_null() {
            return Err(error(502, "插件调用返回空指针"));
        }
        let text = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned();
        unsafe { (self.free_fn)(ptr) };
        serde_json::from_str(&text)
            .map_err(|e| error(502, format!("插件响应 JSON 格式无效：{e}")))
    }
}

impl Drop for LoadedLibrary {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown_fn {
            unsafe { shutdown() };
        }
        #[cfg(windows)]
        if !self.handle.is_null() {
            unsafe {
                win32::FreeLibrary(self.handle);
            }
        }
    }
}

pub fn parse_plugin_response(resp: Value) -> (Option<Value>, std::result::Result<Value, Error>) {
    let config_patch = resp.get("configPatch").filter(|v| v.is_object()).cloned();
    if resp["ok"].as_bool() == Some(true) {
        (config_patch, Ok(resp["data"].clone()))
    } else {
        let status = resp["error"]["status"].as_u64().unwrap_or(502) as u16;
        let message = resp["error"]["message"]
            .as_str()
            .unwrap_or("插件执行失败")
            .to_owned();
        (config_patch, Err(error(status, message)))
    }
}
