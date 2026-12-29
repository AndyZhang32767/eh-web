//! Safe Win32 dynamic loader for JM's standalone closed-source `jcon.dll`.
//!
//! Supports both ABI v2 (isolated per-request `JconContext`, thread-safe & re-entrant
//! across concurrent search workers) and ABI v1 fallback for older DLL builds.
//! Loaded ONLY when a code plugin declares a `"jcon"` native library in its
//! `manifest.json` and passes SHA-256 verification.

use crate::{Result, error};
use serde_json::{Value, json};
use std::ffi::{CString, OsStr, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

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
type FnU32 = unsafe extern "C" fn() -> u32;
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

// ABI v2 context-isolated function pointers
type FnCtxInit = unsafe extern "C" fn(*mut u8, u64) -> i32;
type FnCtxSetVer = unsafe extern "C" fn(*mut u8, *const u8, usize) -> isize;
type FnCtxBuildHeaders =
    unsafe extern "C" fn(*mut u8, u64, u8, *mut u8, usize, *mut u8, usize) -> isize;
type FnCtxDecryptData =
    unsafe extern "C" fn(*mut u8, u64, *const u8, usize, *mut u8, usize) -> isize;
type FnCtxDecryptDomainServer =
    unsafe extern "C" fn(*mut u8, *const u8, usize, *mut u8, usize) -> isize;
type FnCtxScrambleNum = unsafe extern "C" fn(*mut u8, u64, *const u8, usize, u64) -> u32;
type FnCtxMediaPath =
    unsafe extern "C" fn(*mut u8, u32, u64, *const u8, usize, *mut u8, usize) -> isize;

struct JconV2Api {
    ctx_size: usize,
    ctx_init: FnCtxInit,
    ctx_set_version: FnCtxSetVer,
    ctx_build_headers: FnCtxBuildHeaders,
    ctx_decrypt_data: FnCtxDecryptData,
    ctx_decrypt_domain_server: FnCtxDecryptDomainServer,
    ctx_scramble_num: FnCtxScrambleNum,
    ctx_media_path: FnCtxMediaPath,
}

pub struct JconLibrary {
    handle: HModule,
    abi_version: u32,
    next_req_id: AtomicU64,
    v2: Option<JconV2Api>,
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
    parse_likes: Option<unsafe extern "C" fn(*const u8, usize) -> i64>,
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

unsafe fn load_opt_sym<T: Copy>(handle: HModule, name: &str) -> Option<T> {
    let cname = CString::new(name).ok()?;
    let proc = unsafe { GetProcAddress(handle, cname.as_ptr() as *const u8) };
    if proc.is_null() {
        return None;
    }
    Some(unsafe { std::mem::transmute_copy(&proc) })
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
                let abi_version = load_opt_sym::<FnU32>(handle, "jcon_abi_version")
                    .map(|f| f())
                    .unwrap_or(1);

                let v2 = if abi_version >= 2 {
                    let ctx_size_fn = load_opt_sym::<FnCount>(handle, "jcon_ctx_size");
                    let ctx_init = load_opt_sym::<FnCtxInit>(handle, "jcon_ctx_init");
                    let ctx_set_version = load_opt_sym::<FnCtxSetVer>(handle, "jcon_ctx_set_version");
                    let ctx_build_headers =
                        load_opt_sym::<FnCtxBuildHeaders>(handle, "jcon_ctx_build_headers");
                    let ctx_decrypt_data =
                        load_opt_sym::<FnCtxDecryptData>(handle, "jcon_ctx_decrypt_data");
                    let ctx_decrypt_domain_server = load_opt_sym::<FnCtxDecryptDomainServer>(
                        handle,
                        "jcon_ctx_decrypt_domain_server",
                    );
                    let ctx_scramble_num =
                        load_opt_sym::<FnCtxScrambleNum>(handle, "jcon_ctx_scramble_num");
                    let ctx_media_path =
                        load_opt_sym::<FnCtxMediaPath>(handle, "jcon_ctx_media_path");
                    if let (
                        Some(sz),
                        Some(init),
                        Some(set_ver),
                        Some(bh),
                        Some(dd),
                        Some(dds),
                        Some(sn),
                        Some(mp),
                    ) = (
                        ctx_size_fn,
                        ctx_init,
                        ctx_set_version,
                        ctx_build_headers,
                        ctx_decrypt_data,
                        ctx_decrypt_domain_server,
                        ctx_scramble_num,
                        ctx_media_path,
                    ) {
                        let size = sz();
                        if size >= 16 && size <= 4096 {
                            Some(JconV2Api {
                                ctx_size: size,
                                ctx_init: init,
                                ctx_set_version: set_ver,
                                ctx_build_headers: bh,
                                ctx_decrypt_data: dd,
                                ctx_decrypt_domain_server: dds,
                                ctx_scramble_num: sn,
                                ctx_media_path: mp,
                            })
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };

                Ok(Self {
                    handle,
                    abi_version,
                    next_req_id: AtomicU64::new(1),
                    v2,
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
                    parse_likes: load_opt_sym(handle, "jcon_parse_likes"),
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

    pub fn abi_version(&self) -> u32 {
        self.abi_version
    }

    /// Allocates an isolated per-request context buffer for ABI v2 calls.
    fn alloc_ctx(&self, v2: &JconV2Api) -> Vec<u8> {
        let req_id = self.next_req_id.fetch_add(1, Ordering::Relaxed);
        let mut buf = vec![0u8; v2.ctx_size];
        unsafe {
            (v2.ctx_init)(buf.as_mut_ptr(), req_id);
        }
        buf
    }

    pub fn call(&self, op: &str, args: &Value) -> Result<Value> {
        match op {
            "abiVersion" => Ok(json!(self.abi_version)),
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
                let n = if let Some(ref v2) = self.v2 {
                    let mut ctx = self.alloc_ctx(v2);
                    unsafe {
                        if !ver.is_empty() {
                            (v2.ctx_set_version)(ctx.as_mut_ptr(), ver.as_ptr(), ver.len());
                        }
                        (v2.ctx_build_headers)(
                            ctx.as_mut_ptr(),
                            ts,
                            use_content_secret,
                            token.as_mut_ptr(),
                            token.len(),
                            param.as_mut_ptr(),
                            param.len(),
                        )
                    }
                } else {
                    unsafe {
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
                    }
                };
                if n <= 0 {
                    return Err(error(500, "jcon buildHeadersVer 失败"));
                }
                let token_str = String::from_utf8_lossy(&token)
                    .trim_end_matches('\0')
                    .to_owned();
                let param_str = String::from_utf8_lossy(&param[..(n as usize).min(param.len())])
                    .trim_end_matches('\0')
                    .to_owned();
                Ok(json!({ "token": token_str, "tokenparam": param_str }))
            }
            "decryptData" => {
                let ts = args["ts"].as_u64().unwrap_or(0);
                let b64 = args["data"].as_str().unwrap_or("");
                let cap = b64.len().max(256) + 256;
                let mut out = vec![0u8; cap];
                let n = if let Some(ref v2) = self.v2 {
                    let mut ctx = self.alloc_ctx(v2);
                    unsafe {
                        (v2.ctx_decrypt_data)(
                            ctx.as_mut_ptr(),
                            ts,
                            b64.as_ptr(),
                            b64.len(),
                            out.as_mut_ptr(),
                            out.len(),
                        )
                    }
                } else {
                    unsafe {
                        (self.decrypt_data)(ts, b64.as_ptr(), b64.len(), out.as_mut_ptr(), out.len())
                    }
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
                let n = if let Some(ref v2) = self.v2 {
                    let mut ctx = self.alloc_ctx(v2);
                    unsafe {
                        (v2.ctx_decrypt_domain_server)(
                            ctx.as_mut_ptr(),
                            b64.as_ptr(),
                            b64.len(),
                            out.as_mut_ptr(),
                            out.len(),
                        )
                    }
                } else {
                    unsafe {
                        (self.decrypt_domain_server)(
                            b64.as_ptr(),
                            b64.len(),
                            out.as_mut_ptr(),
                            out.len(),
                        )
                    }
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
                let num = if let Some(ref v2) = self.v2 {
                    let mut ctx = self.alloc_ctx(v2);
                    unsafe {
                        (v2.ctx_scramble_num)(
                            ctx.as_mut_ptr(),
                            photo_id,
                            filename.as_ptr(),
                            filename.len(),
                            scramble_id,
                        )
                    }
                } else {
                    unsafe {
                        (self.scramble_num)(photo_id, filename.as_ptr(), filename.len(), scramble_id)
                    }
                };
                Ok(json!(num))
            }
            "parseLikes" => {
                let Some(parse) = self.parse_likes else { return Ok(Value::Null) };
                let text = args["text"].as_str().unwrap_or("");
                let n = unsafe { parse(text.as_ptr(), text.len()) };
                Ok(if n >= 0 { json!(n) } else { Value::Null })
            }
            "mediaPath" => {
                let kind = args["kind"].as_u64().unwrap_or(0) as u32;
                let id = args["id"].as_u64().unwrap_or(0);
                let name = args["name"].as_str().unwrap_or("");
                let out = if let Some(ref v2) = self.v2 {
                    let mut ctx = self.alloc_ctx(v2);
                    read_buf(256, |p, c| unsafe {
                        (v2.ctx_media_path)(ctx.as_mut_ptr(), kind, id, name.as_ptr(), name.len(), p, c)
                    })
                } else {
                    read_buf(256, |p, c| unsafe {
                        (self.media_path)(kind, id, name.as_ptr(), name.len(), p, c)
                    })
                };
                Ok(json!(out))
            }
            _ => Err(error(400, format!("未知的 jcon 操作：{op}"))),
        }
    }
}
