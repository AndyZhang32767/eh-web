//! Generic Win32 dynamic loader for plugin native libraries implementing the
//! standard EH-Web Native Plugin ABI (`ehp_native_abi_version`, `ehp_native_invoke`,
//! `ehp_native_free`).
//!
//! Keeps the host 100% plugin-agnostic: all domain/protocol-specific operations live
//! inside each plugin's own DLL and JS entry script, verified via SHA-256 at load time.

use crate::{Result, error};
use std::collections::HashMap;
use std::ffi::{CString, OsStr, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;

type HModule = *mut c_void;
type FarProc = *const c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(lp_lib_file_name: *const u16) -> HModule;
    fn GetProcAddress(h_module: HModule, lp_proc_name: *const u8) -> FarProc;
    fn FreeLibrary(h_lib_module: HModule) -> i32;
}

type FnNativeAbiVersion = unsafe extern "C" fn() -> u32;
type FnNativeInvoke = unsafe extern "C" fn(
    *const u8,
    usize,
    *const u8,
    usize,
    *mut *mut u8,
    *mut usize,
) -> i32;
type FnNativeFree = unsafe extern "C" fn(*mut u8, usize);

pub type NativeLibraryMap = HashMap<String, Arc<NativeLibrary>>;

pub struct NativeLibrary {
    name: String,
    handle: HModule,
    abi_version: u32,
    invoke: FnNativeInvoke,
    free: FnNativeFree,
}

unsafe impl Send for NativeLibrary {}
unsafe impl Sync for NativeLibrary {}

impl Drop for NativeLibrary {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                FreeLibrary(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

unsafe fn load_sym<T: Copy>(handle: HModule, lib_name: &str, sym: &str) -> Result<T> {
    let cname = CString::new(sym).map_err(|_| error(500, "无效的符号名"))?;
    let proc = unsafe { GetProcAddress(handle, cname.as_ptr() as *const u8) };
    if proc.is_null() {
        return Err(error(
            500,
            format!("插件原生库 {lib_name} 缺少标准导出符号 {sym}"),
        ));
    }
    Ok(unsafe { std::mem::transmute_copy(&proc) })
}

impl NativeLibrary {
    pub fn load(name: &str, path: &Path) -> Result<Self> {
        let wide: Vec<u16> = OsStr::new(path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
        if handle.is_null() {
            let os_err = std::io::Error::last_os_error();
            return Err(error(
                500,
                format!("无法加载插件原生库 {name} ({}): {os_err}", path.display()),
            ));
        }

        let res = unsafe {
            (|| -> Result<Self> {
                let abi_fn: FnNativeAbiVersion = load_sym(handle, name, "ehp_native_abi_version")?;
                let abi_version = abi_fn();
                if abi_version < 1 {
                    return Err(error(
                        500,
                        format!("插件原生库 {name} 返回了不受支持的 ABI 版本：{abi_version}"),
                    ));
                }
                let invoke: FnNativeInvoke = load_sym(handle, name, "ehp_native_invoke")?;
                let free: FnNativeFree = load_sym(handle, name, "ehp_native_free")?;
                Ok(Self {
                    name: name.to_owned(),
                    handle,
                    abi_version,
                    invoke,
                    free,
                })
            })()
        };

        if res.is_err() {
            unsafe {
                FreeLibrary(handle);
            }
        }
        res
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn abi_version(&self) -> u32 {
        self.abi_version
    }

    pub fn invoke(&self, op: &str, req_json: &str) -> Result<String> {
        let mut out_ptr: *mut u8 = std::ptr::null_mut();
        let mut out_len: usize = 0;
        let rc = unsafe {
            (self.invoke)(
                op.as_ptr(),
                op.len(),
                req_json.as_ptr(),
                req_json.len(),
                &mut out_ptr,
                &mut out_len,
            )
        };
        let payload = if !out_ptr.is_null() {
            let s = unsafe {
                let slice = std::slice::from_raw_parts(out_ptr, out_len);
                String::from_utf8_lossy(slice).into_owned()
            };
            unsafe {
                (self.free)(out_ptr, out_len);
            }
            s
        } else {
            String::new()
        };
        if rc >= 0 {
            Ok(payload)
        } else {
            let status = (-rc).clamp(400, 599) as u16;
            let msg = if payload.is_empty() {
                format!("插件原生库 {} 调用 {} 失败（错误码 {rc}）", self.name, op)
            } else {
                payload
            };
            Err(error(status, msg))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn loads_standard_ehp_native_plugin_dll_end_to_end() {
        let dll = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("plugin")
            .join("jm")
            .join("bin")
            .join("windows-x64")
            .join("jcon.dll");
        if !dll.is_file() {
            return;
        }
        let lib = NativeLibrary::load("jcon", &dll).expect("load jcon.dll via standard ABI");
        assert_eq!(lib.name(), "jcon");
        assert_eq!(lib.abi_version(), 1);
        assert_eq!(lib.invoke("abiVersion", "{}").unwrap(), "2");
        let ep = lib.invoke("endpoint", r#"{"kind":3}"#).unwrap();
        assert_eq!(ep, r#""/week/filter""#);
        let scr = lib
            .invoke(
                "scrambleNum",
                r#"{"photoId":250000,"filename":"00001.webp","scrambleId":220980}"#,
            )
            .unwrap();
        assert_eq!(scr, "10");
        assert!(lib.invoke("unknownOp", "{}").is_err());
    }
}
