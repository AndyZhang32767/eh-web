//! Safe Win32 dynamic loader for JM's standalone closed-source `jcon.dll`.
//!
//! Loaded ONLY when a code plugin declares a `"jcon"` native library in its
//! `manifest.json` and passes SHA-256 verification. Base EH/EX and all other
//! plugins (NH, Hitomi, etc.) never load any DLL.

use crate::{Result, error};
use serde_json::{Value, json};
use std::ffi::{CString, OsStr, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

type HModule = *mut c_void;
type FarProc = *const c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(lp_lib_file_name: *const u16) -> HModule;
    fn GetProcAddress(h_module: HModule, lp_proc_name: *const u8) -> FarProc;
    fn FreeLibrary(h_lib_module: HModule) -> i32;
}

type FnBuf0 = unsafe extern "C" fn(*mut u8, usize) -> isize;
type FnCount = unsafe extern "C" fn() -> usize;
type FnBufAt = unsafe extern "C" fn(usize, *mut u8, usize) -> isize;
type FnU64 = unsafe extern "C" fn() -> u64;
type FnEndpoint = unsafe extern "C" fn(u32, *mut u8, usize) -> isize;
type FnBuildHeadersVer = unsafe extern "C" fn(
    u64,
    *const u8,
    usize,
    u8,
    *mut u8,
    usize,
    *mut u8,
    usize,
) -> isize;
type FnDecryptData = unsafe extern "C" fn(u64, *const u8, usize, *mut u8, usize) -> isize;
type FnDecryptDomainServer = unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> isize;
type FnScrambleNum = unsafe extern "C" fn(u64, *const u8, usize, u64) -> u32;
type FnMediaPath = unsafe extern "C" fn(u32, u64, *const u8, usize, *mut u8, usize) -> isize;

pub struct JconLibrary {
    handle: HModule,
    default_api_domain: FnBuf0,
    api_domain_count: FnCount,
    api_domain_at: FnBufAt,
    img_cdn_count: FnCount,
    img_cdn_at: FnBufAt,
    domain_server_count: FnCount,
    domain_server_at: FnBufAt,
    user_agent: FnBuf0,
    default_scramble_id: FnU64,
    endpoint_path: FnEndpoint,
    build_headers_ver: FnBuildHeadersVer,
    decrypt_data: FnDecryptData,
    decrypt_domain_server: FnDecryptDomainServer,
    scramble_num: FnScrambleNum,
    media_path: FnMediaPath,
}

unsafe impl Send for JconLibrary {}
unsafe impl Sync for JconLibrary {}

impl Drop for JconLibrary {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                FreeLibrary(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

unsafe fn load_sym<T: Copy>(handle: HModule, name: &str) -> Result<T> {
    let cname = CString::new(name).map_err(|_| error(500, "无效的符号名"))?;
    let proc = unsafe { GetProcAddress(handle, cname.as_ptr() as *const u8) };
    if proc.is_null() {
        return Err(error(500, format!("jcon.dll 缺少导出符号 {name}")));
    }
    Ok(unsafe { std::mem::transmute_copy(&proc) })
}

fn read_buf(cap: usize, fill: impl FnOnce(*mut u8, usize) -> isize) -> String {
    let mut buf = vec![0u8; cap];
    let n = fill(buf.as_mut_ptr(), buf.len());
    if n <= 0 {
        return String::new();
    }
    buf.truncate((n as usize).min(buf.len()));
    String::from_utf8_lossy(&buf).into_owned()
}

impl JconLibrary {
    pub fn load(path: &Path) -> Result<Self> {
        let wide: Vec<u16> = OsStr::new(path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
        if handle.is_null() {
            let os_err = std::io::Error::last_os_error();
            return Err(error(
                500,
                format!("无法加载 jcon.dll ({}): {os_err}", path.display()),
            ));
        }

        let res = unsafe {
            (|| -> Result<Self> {
                Ok(Self {
                    handle,
                    default_api_domain: load_sym(handle, "jcon_default_api_domain")?,
                    api_domain_count: load_sym(handle, "jcon_api_domain_count")?,
                    api_domain_at: load_sym(handle, "jcon_api_domain_at")?,
                    img_cdn_count: load_sym(handle, "jcon_img_cdn_count")?,
                    img_cdn_at: load_sym(handle, "jcon_img_cdn_at")?,
                    domain_server_count: load_sym(handle, "jcon_domain_server_count")?,
                    domain_server_at: load_sym(handle, "jcon_domain_server_at")?,
                    user_agent: load_sym(handle, "jcon_user_agent")?,
                    default_scramble_id: load_sym(handle, "jcon_default_scramble_id")?,
                    endpoint_path: load_sym(handle, "jcon_endpoint_path")?,
                    build_headers_ver: load_sym(handle, "jcon_build_headers_ver")?,
                    decrypt_data: load_sym(handle, "jcon_decrypt_data")?,
                    decrypt_domain_server: load_sym(handle, "jcon_decrypt_domain_server")?,
                    scramble_num: load_sym(handle, "jcon_scramble_num")?,
                    media_path: load_sym(handle, "jcon_media_path")?,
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

    pub fn call(&self, op: &str, args: &Value) -> Result<Value> {
        match op {
            "defaultApiDomain" => Ok(json!(read_buf(128, |p, c| unsafe {
                (self.default_api_domain)(p, c)
            }))),
            "apiDomains" => {
                let n = unsafe { (self.api_domain_count)() };
                let list: Vec<String> = (0..n)
                    .map(|i| read_buf(128, |p, c| unsafe { (self.api_domain_at)(i, p, c) }))
                    .filter(|s| !s.is_empty())
                    .collect();
                Ok(json!(list))
            }
            "imgCdnDomains" => {
                let n = unsafe { (self.img_cdn_count)() };
                let list: Vec<String> = (0..n)
                    .map(|i| read_buf(128, |p, c| unsafe { (self.img_cdn_at)(i, p, c) }))
                    .filter(|s| !s.is_empty())
                    .collect();
                Ok(json!(list))
            }
            "domainServerUrls" => {
                let n = unsafe { (self.domain_server_count)() };
                let list: Vec<String> = (0..n)
                    .map(|i| read_buf(256, |p, c| unsafe { (self.domain_server_at)(i, p, c) }))
                    .filter(|s| !s.is_empty())
                    .collect();
                Ok(json!(list))
            }
            "userAgent" => Ok(json!(read_buf(256, |p, c| unsafe {
                (self.user_agent)(p, c)
            }))),
            "defaultScrambleId" => Ok(json!(unsafe { (self.default_scramble_id)() })),
            "endpoint" => {
                let kind = args["kind"].as_u64().unwrap_or(0) as u32;
                Ok(json!(read_buf(64, |p, c| unsafe {
                    (self.endpoint_path)(kind, p, c)
                })))
            }
            "buildHeadersVer" => {
                let ts = args["ts"].as_u64().unwrap_or(0);
                let ver = args["version"].as_str().unwrap_or("");
                let use_content_secret = if args["useContentSecret"].as_bool().unwrap_or(false) {
                    1u8
                } else {
                    0u8
                };
                let mut token = vec![0u8; 64];
                let mut param = vec![0u8; 64];
                let n = unsafe {
                    (self.build_headers_ver)(
                        ts,
                        ver.as_ptr(),
                        ver.len(),
                        use_content_secret,
                        token.as_mut_ptr(),
                        token.len(),
                        param.as_mut_ptr(),
                        param.len(),
                    )
                };
                if n <= 0 {
                    return Err(error(500, "jcon buildHeadersVer 失败"));
                }
                let token_str = String::from_utf8_lossy(&token)
                    .trim_end_matches('\0')
                    .to_owned();
                let param_str = String::from_utf8_lossy(&param)
                    .trim_end_matches('\0')
                    .to_owned();
                Ok(json!({ "token": token_str, "tokenparam": param_str }))
            }
            "decryptData" => {
                let ts = args["ts"].as_u64().unwrap_or(0);
                let b64 = args["data"].as_str().unwrap_or("");
                let cap = b64.len().max(256) + 256;
                let mut out = vec![0u8; cap];
                let n = unsafe {
                    (self.decrypt_data)(ts, b64.as_ptr(), b64.len(), out.as_mut_ptr(), out.len())
                };
                if n < 0 {
                    return Err(error(502, "jcon decryptData 失败"));
                }
                out.truncate((n as usize).min(out.len()));
                Ok(json!(String::from_utf8_lossy(&out).into_owned()))
            }
            "decryptDomainServer" => {
                let b64 = args["data"].as_str().unwrap_or("");
                let cap = b64.len().max(256) + 256;
                let mut out = vec![0u8; cap];
                let n = unsafe {
                    (self.decrypt_domain_server)(
                        b64.as_ptr(),
                        b64.len(),
                        out.as_mut_ptr(),
                        out.len(),
                    )
                };
                if n < 0 {
                    return Err(error(502, "jcon decryptDomainServer 失败"));
                }
                out.truncate((n as usize).min(out.len()));
                Ok(json!(String::from_utf8_lossy(&out).into_owned()))
            }
            "scrambleNum" => {
                let photo_id = args["photoId"].as_u64().unwrap_or(0);
                let filename = args["filename"].as_str().unwrap_or("");
                let scramble_id = args["scrambleId"].as_u64().unwrap_or(0);
                let num = unsafe {
                    (self.scramble_num)(photo_id, filename.as_ptr(), filename.len(), scramble_id)
                };
                Ok(json!(num))
            }
            "mediaPath" => {
                let kind = args["kind"].as_u64().unwrap_or(0) as u32;
                let id = args["id"].as_u64().unwrap_or(0);
                let name = args["name"].as_str().unwrap_or("");
                Ok(json!(read_buf(256, |p, c| unsafe {
                    (self.media_path)(kind, id, name.as_ptr(), name.len(), p, c)
                })))
            }
            _ => Err(error(400, format!("未知的 jcon 操作：{op}"))),
        }
    }
}
