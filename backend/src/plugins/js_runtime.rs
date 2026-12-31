//! Embedded pure-Rust JavaScript plugin runtime powered by `boa_engine`.
//!
//! Each installed code plugin (`plugin.js`) runs inside its own dedicated worker
//! thread with a persistent Boa `Context` (so in-memory caches like Hitomi's
//! `gg.js` table or JM's keep-alive status persist cleanly without re-parsing).
//! All network, config, storage, and optional native library operations go
//! through the audited `eh` host bridge.

use crate::plugins::native_bridge::NativeLibraryMap;
use crate::{App, Result, error, read, save};
use base64::Engine as _;
use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{Context, JsArgs, JsError, JsResult, JsString, JsValue, NativeFunction, Source, js_string};
use futures_util::future::join_all;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, mpsc};
use std::time::{Duration, Instant};

const JS_WORKER_POOL_SIZE: usize = 6;

struct JsRequest {
    payload: Value,
    reply: mpsc::SyncSender<Result<Value>>,
}

pub struct JsPluginRuntime {
    tx: Option<mpsc::Sender<JsRequest>>,
    workers: Vec<std::thread::JoinHandle<()>>,
    manifest: Value,
}

impl Drop for JsPluginRuntime {
    fn drop(&mut self) {
        self.tx.take();
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

impl JsPluginRuntime {
    pub fn load(
        app: App,
        id: String,
        plugin_dir: PathBuf,
        source_code: String,
        native_libs: Arc<NativeLibraryMap>,
    ) -> Result<Self> {
        let rt_handle = tokio::runtime::Handle::current();
        let (tx, rx) = mpsc::channel::<JsRequest>();
        let shared_rx = Arc::new(Mutex::new(rx));
        let mut workers = Vec::with_capacity(JS_WORKER_POOL_SIZE);
        let mut init_rxs = Vec::with_capacity(JS_WORKER_POOL_SIZE);
        let mut manifest_out: Option<Value> = None;

        // Spawn all Boa worker threads in parallel so startup doesn't wait sequentially per worker.
        for idx in 0..JS_WORKER_POOL_SIZE {
            let (init_tx, init_rx) = mpsc::sync_channel::<Result<Value>>(1);
            let app_c = app.clone();
            let rt_c = rt_handle.clone();
            let pdir_c = plugin_dir.clone();
            let src_c = source_code.clone();
            let native_c = native_libs.clone();
            let rx_c = shared_rx.clone();

            let thread_name = format!("eh-plugin-{id}-{idx}");
            let worker = std::thread::Builder::new()
                .name(thread_name)
                .spawn(move || {
                    let mut ctx = Context::default();
                    install_host_api(&mut ctx, app_c, rt_c, pdir_c, native_c);

                    if let Err(e) = ctx.eval(Source::from_bytes(src_c.as_bytes())) {
                        let _ = init_tx.send(Err(error(500, format!("加载插件 JS 失败：{e}"))));
                        return;
                    }

                    let manifest_res = call_plugin_manifest(&mut ctx);
                    let ok = manifest_res.is_ok();
                    let _ = init_tx.send(manifest_res);
                    if !ok {
                        return;
                    }

                    loop {
                        let next = {
                            let guard = rx_c.lock().unwrap();
                            guard.recv()
                        };
                        let Ok(req) = next else { break };
                        let res = call_plugin_invoke(&mut ctx, &req.payload);
                        let _ = req.reply.send(res);
                    }
                })
                .map_err(|e| error(500, format!("无法启动插件工作线程：{e}")))?;

            workers.push(worker);
            init_rxs.push(init_rx);
        }

        for init_rx in init_rxs {
            let manifest = init_rx
                .recv()
                .map_err(|_| error(500, "插件初始化线程异常退出"))??;
            if manifest_out.is_none() {
                manifest_out = Some(manifest);
            }
        }

        Ok(Self {
            tx: Some(tx),
            workers,
            manifest: manifest_out.unwrap_or(Value::Null),
        })
    }

    pub fn manifest(&self) -> &Value {
        &self.manifest
    }

    pub fn invoke(&self, payload: Value) -> Result<Value> {
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| error(500, "插件运行时已关闭"))?;
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        tx.send(JsRequest {
            payload,
            reply: reply_tx,
        })
        .map_err(|_| error(500, "插件工作线程不可用"))?;
        reply_rx
            .recv()
            .map_err(|_| error(500, "插件调用无响应"))?
    }
}

fn call_plugin_manifest(ctx: &mut Context) -> Result<Value> {
    let val = ctx
        .eval(Source::from_bytes(
            b"JSON.stringify(globalThis.plugin && typeof globalThis.plugin.manifest === 'function' ? globalThis.plugin.manifest() : null)",
        ))
        .map_err(|e| error(500, format!("调用 plugin.manifest() 失败：{e}")))?;
    let s = val
        .to_string(ctx)
        .map_err(|e| error(500, format!("plugin.manifest() 返回值无效：{e}")))?
        .to_std_string_escaped();
    let parsed: Value = serde_json::from_str(&s)
        .map_err(|e| error(500, format!("解析 plugin.manifest() JSON 失败：{e}")))?;
    if parsed.is_null() {
        return Err(error(500, "插件未导出 globalThis.plugin.manifest()"));
    }
    Ok(parsed)
}

fn call_plugin_invoke(ctx: &mut Context, payload: &Value) -> Result<Value> {
    let req_str = serde_json::to_string(payload)
        .map_err(|e| error(500, format!("序列化插件请求失败：{e}")))?;
    ctx.register_global_property(
        js_string!("__eh_req__"),
        JsValue::from(JsString::from(req_str)),
        Attribute::WRITABLE | Attribute::CONFIGURABLE,
    )
    .map_err(|e| error(500, format!("设置插件请求参数失败：{e}")))?;

    let val = ctx
        .eval(Source::from_bytes(
            br#"(function(){
                try {
                    const req = JSON.parse(globalThis.__eh_req__);
                    globalThis.__eh_req__ = '';
                    const data = globalThis.plugin.invoke(req);
                    return JSON.stringify({ ok: true, data: data === undefined ? null : data });
                } catch (err) {
                    globalThis.__eh_req__ = '';
                    const status = (err && typeof err.status === 'number') ? err.status : 500;
                    const message = (err && err.message) ? String(err.message) : String(err);
                    return JSON.stringify({ ok: false, status, message });
                }
            })()"#,
        ))
        .map_err(|e| error(500, format!("执行 plugin.invoke() 失败：{e}")))?;

    let raw = val
        .to_string(ctx)
        .map_err(|e| error(500, format!("plugin.invoke() 返回值无效：{e}")))?
        .to_std_string_escaped();
    let resp: Value = serde_json::from_str(&raw)
        .map_err(|e| error(500, format!("解析 plugin.invoke() JSON 失败：{e}")))?;

    if resp["ok"].as_bool() == Some(true) {
        Ok(resp["data"].clone())
    } else {
        let code = resp["status"].as_u64().unwrap_or(500).clamp(400, 599) as u16;
        let msg = resp["message"]
            .as_str()
            .unwrap_or("插件执行失败")
            .to_owned();
        Err(error(code, msg))
    }
}

fn arg_str(args: &[JsValue], idx: usize, ctx: &mut Context) -> JsResult<String> {
    Ok(args
        .get_or_undefined(idx)
        .to_string(ctx)?
        .to_std_string_escaped())
}

fn install_host_api(
    ctx: &mut Context,
    app: App,
    rt: tokio::runtime::Handle,
    _plugin_dir: PathBuf,
    native_libs: Arc<NativeLibraryMap>,
) {
    let fn_http = http_function(app.clone(), rt.clone(), false);
    let fn_http_local = http_function(app.clone(), rt.clone(), true);

    let app_batch = app.clone();
    let rt_batch = rt.clone();
    let fn_http_batch = unsafe {
        NativeFunction::from_closure(move |_this, args, ctx| {
            let req_str = arg_str(args, 0, ctx)?;
            let reqs: Vec<Value> = serde_json::from_str(&req_str)
                .map_err(|e| JsError::from_opaque(JsValue::from(JsString::from(e.to_string()))))?;
            let opts: Value = if args.len() > 1 && !args[1].is_undefined() && !args[1].is_null() {
                let s = arg_str(args, 1, ctx)?;
                serde_json::from_str(&s).unwrap_or(json!({}))
            } else {
                json!({})
            };
            let resps = rt_batch.block_on(exec_http_batch(&app_batch, &reqs, &opts));
            let out = serde_json::to_string(&resps).unwrap_or_else(|_| "[]".into());
            Ok(JsValue::from(JsString::from(out)))
        })
    };

    let rt_ping = rt.clone();
    let fn_tcping = unsafe {
        NativeFunction::from_closure(move |_this, args, ctx| {
            let host = arg_str(args, 0, ctx)?;
            let port = args.get_or_undefined(1).to_u32(ctx).unwrap_or(443) as u16;
            let timeout_ms = args.get_or_undefined(2).to_u32(ctx).unwrap_or(3000) as u64;
            let ms = rt_ping.block_on(exec_tcping(&host, port, timeout_ms));
            Ok(JsValue::from(ms))
        })
    };

    let rt_ping_batch = rt.clone();
    let fn_tcping_batch = unsafe {
        NativeFunction::from_closure(move |_this, args, ctx| {
            let raw = arg_str(args, 0, ctx)?;
            let items: Vec<Value> = serde_json::from_str(&raw).unwrap_or_default();
            let results = rt_ping_batch.block_on(async {
                let futs = items.iter().map(|item| {
                    let host = item["host"].as_str().unwrap_or("").to_owned();
                    let port = item["port"].as_u64().unwrap_or(443) as u16;
                    let timeout_ms = item["timeoutMs"].as_u64().unwrap_or(3000);
                    async move { exec_tcping(&host, port, timeout_ms).await }
                });
                join_all(futs).await
            });
            let out = serde_json::to_string(&results).unwrap_or_else(|_| "[]".into());
            Ok(JsValue::from(JsString::from(out)))
        })
    };

    let app_cfg_get = app.clone();
    let fn_cfg_get = unsafe {
        NativeFunction::from_closure(move |_this, _args, _ctx| {
            let cfg = app_cfg_get.config();
            let out = serde_json::to_string(&*cfg).unwrap_or_else(|_| "{}".into());
            Ok(JsValue::from(JsString::from(out)))
        })
    };

    let app_cfg_patch = app.clone();
    let fn_cfg_patch = unsafe {
        NativeFunction::from_closure(move |_this, args, ctx| {
            let raw = arg_str(args, 0, ctx)?;
            let patch: Value = serde_json::from_str(&raw)
                .map_err(|e| JsError::from_opaque(JsValue::from(JsString::from(e.to_string()))))?;
            app_cfg_patch
                .patch(patch)
                .map_err(|e| JsError::from_opaque(JsValue::from(JsString::from(e.1))))?;
            Ok(JsValue::from(true))
        })
    };

    let app_read = app.clone();
    let fn_data_read = unsafe {
        NativeFunction::from_closure(move |_this, args, ctx| {
            let name = arg_str(args, 0, ctx)?;
            let fallback_raw = args
                .get(1)
                .map(|v| v.to_string(ctx).map(|s| s.to_std_string_escaped()))
                .transpose()?
                .unwrap_or_else(|| "null".into());
            let fallback: Value = serde_json::from_str(&fallback_raw).unwrap_or(Value::Null);
            let Some(path) = safe_data_path(&app_read.dir, &name) else {
                return Err(JsError::from_opaque(JsValue::from(js_string!(
                    "非法的插件数据文件名"
                ))));
            };
            let val = read(&path, fallback).unwrap_or(Value::Null);
            let out = serde_json::to_string(&val).unwrap_or_else(|_| "null".into());
            Ok(JsValue::from(JsString::from(out)))
        })
    };

    let app_write = app.clone();
    let fn_data_write = unsafe {
        NativeFunction::from_closure(move |_this, args, ctx| {
            let name = arg_str(args, 0, ctx)?;
            let raw = arg_str(args, 1, ctx)?;
            let val: Value = serde_json::from_str(&raw)
                .map_err(|e| JsError::from_opaque(JsValue::from(JsString::from(e.to_string()))))?;
            let Some(path) = safe_data_path(&app_write.dir, &name) else {
                return Err(JsError::from_opaque(JsValue::from(js_string!(
                    "非法的插件数据文件名"
                ))));
            };
            save(&path, &val)
                .map_err(|e| JsError::from_opaque(JsValue::from(JsString::from(e.1))))?;
            Ok(JsValue::from(true))
        })
    };

    let fn_b64_decode = NativeFunction::from_fn_ptr(|_this, args, ctx| {
        let raw = arg_str(args, 0, ctx)?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(raw.trim())
            .unwrap_or_default();
        Ok(JsValue::from(JsString::from(
            String::from_utf8_lossy(&bytes).into_owned(),
        )))
    });

    let fn_b64_encode = NativeFunction::from_fn_ptr(|_this, args, ctx| {
        let raw = arg_str(args, 0, ctx)?;
        let out = base64::engine::general_purpose::STANDARD.encode(raw.as_bytes());
        Ok(JsValue::from(JsString::from(out)))
    });

    let fn_b64_u32be = NativeFunction::from_fn_ptr(|_this, args, ctx| {
        let raw = arg_str(args, 0, ctx)?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(raw.trim())
            .unwrap_or_default();
        let ids: Vec<u32> = bytes
            .chunks_exact(4)
            .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        let out = serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into());
        Ok(JsValue::from(JsString::from(out)))
    });

    let fn_sha256 = NativeFunction::from_fn_ptr(|_this, args, ctx| {
        let raw = arg_str(args, 0, ctx)?;
        let mut h = Sha256::new();
        h.update(raw.as_bytes());
        Ok(JsValue::from(JsString::from(hex::encode(h.finalize()))))
    });

    let fn_url_encode = NativeFunction::from_fn_ptr(|_this, args, ctx| {
        let raw = arg_str(args, 0, ctx)?;
        let encoded =
            percent_encoding::utf8_percent_encode(&raw, percent_encoding::NON_ALPHANUMERIC)
                .to_string();
        Ok(JsValue::from(JsString::from(encoded)))
    });

    let app_warn = app.clone();
    let fn_warn = unsafe {
        NativeFunction::from_closure(move |_this, args, ctx| {
            let msg = arg_str(args, 0, ctx)?;
            app_warn.record_warning(msg);
            Ok(JsValue::undefined())
        })
    };

    let native_invoke_libs = native_libs.clone();
    let fn_native_invoke = unsafe {
        NativeFunction::from_closure(move |_this, args, ctx| {
            let lib_name = arg_str(args, 0, ctx)?;
            let op = arg_str(args, 1, ctx)?;
            let req_json = if args.len() > 2 && !args[2].is_undefined() && !args[2].is_null() {
                arg_str(args, 2, ctx)?
            } else {
                "{}".to_owned()
            };
            let Some(lib) = native_invoke_libs.get(&lib_name) else {
                return Err(JsError::from_opaque(JsValue::from(JsString::from(format!(
                    "此插件未加载原生库 {lib_name}"
                )))));
            };
            let out = lib
                .invoke(&op, &req_json)
                .map_err(|e| JsError::from_opaque(JsValue::from(JsString::from(e.1))))?;
            Ok(JsValue::from(JsString::from(out)))
        })
    };

    let native_has_libs = native_libs.clone();
    let fn_has_native = unsafe {
        NativeFunction::from_closure(move |_this, args, ctx| {
            let lib_name = arg_str(args, 0, ctx)?;
            Ok(JsValue::from(native_has_libs.contains_key(&lib_name)))
        })
    };

    let app_utd_loaded = app.clone();
    let fn_utd_loaded = unsafe {
        NativeFunction::from_closure(move |_this, _args, _ctx| {
            Ok(JsValue::from(app_utd_loaded.utd.is_loaded()))
        })
    };

    let app_utd_resolve = app.clone();
    let fn_utd_resolve = unsafe {
        NativeFunction::from_closure(move |_this, args, ctx| {
            let target_site = arg_str(args, 0, ctx)?;
            let terms_raw = arg_str(args, 1, ctx)?;
            let terms: Vec<String> = serde_json::from_str(&terms_raw).unwrap_or_default();
            let res = app_utd_resolve
                .utd
                .resolve_eh_terms_for_site(&target_site, &terms);
            let out = serde_json::to_string(&res).unwrap_or_else(|_| "[]".into());
            Ok(JsValue::from(JsString::from(out)))
        })
    };

    let eh_obj = ObjectInitializer::new(ctx)
        .function(fn_http, js_string!("http"), 1)
        .function(fn_http_local, js_string!("httpLocal"), 1)
        .function(fn_http_batch, js_string!("httpBatch"), 2)
        .function(fn_tcping, js_string!("tcping"), 3)
        .function(fn_tcping_batch, js_string!("tcpingBatch"), 1)
        .function(fn_cfg_get, js_string!("configGet"), 0)
        .function(fn_cfg_patch, js_string!("configPatch"), 1)
        .function(fn_data_read, js_string!("dataReadJson"), 2)
        .function(fn_data_write, js_string!("dataWriteJson"), 2)
        .function(fn_b64_decode, js_string!("base64Decode"), 1)
        .function(fn_b64_encode, js_string!("base64Encode"), 1)
        .function(fn_b64_u32be, js_string!("base64ToU32BE"), 1)
        .function(fn_sha256, js_string!("sha256"), 1)
        .function(fn_url_encode, js_string!("urlEncode"), 1)
        .function(fn_warn, js_string!("warn"), 1)
        .function(fn_native_invoke, js_string!("nativeInvoke"), 3)
        .function(fn_has_native, js_string!("hasNative"), 1)
        .function(fn_utd_loaded, js_string!("utdLoaded"), 0)
        .function(fn_utd_resolve, js_string!("utdResolve"), 2)
        .build();

    let _ = ctx.register_global_property(
        js_string!("eh"),
        JsValue::from(eh_obj),
        Attribute::READONLY,
    );
}

fn safe_data_path(dir: &Path, filename: &str) -> Option<PathBuf> {
    if filename.is_empty()
        || filename.contains(['/', '\\', ':'])
        || filename.contains("..")
        || !filename.ends_with(".json")
    {
        return None;
    }
    Some(dir.join(filename))
}

fn http_function(app: App, rt: tokio::runtime::Handle, local: bool) -> NativeFunction {
    unsafe {
        NativeFunction::from_closure(move |_this, args, ctx| {
            let raw = arg_str(args, 0, ctx)?;
            let req: Value = serde_json::from_str(&raw)
                .map_err(|e| JsError::from_opaque(JsValue::from(JsString::from(e.to_string()))))?;
            let response = rt.block_on(exec_http(&app, &req, local));
            Ok(JsValue::from(JsString::from(response.to_string())))
        })
    }
}

fn loopback_http_url(raw: &str) -> bool {
    let Ok(url) = url::Url::parse(raw) else { return false };
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && match url.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        }
}

#[cfg(test)]
#[test]
fn local_http_bridge_requires_literal_loopback_without_credentials() {
    assert!(loopback_http_url("http://127.0.0.1:3107/api/users/profile"));
    assert!(loopback_http_url("http://[::1]/"));
    for url in [
        "http://localhost:3107",
        "http://127.0.0.1.example.org/",
        "http://127.0.0.1@example.org/",
        "http://user:password@127.0.0.1/",
        "http://192.168.1.1/",
        "ftp://127.0.0.1/",
    ] {
        assert!(!loopback_http_url(url));
    }
}

async fn exec_http(app: &App, req: &Value, local: bool) -> Value {
    let url = req["url"].as_str().unwrap_or("");
    let method_str = req["method"].as_str().unwrap_or("GET").to_ascii_uppercase();
    let timeout_ms = req["timeoutMs"].as_u64().unwrap_or(20_000).clamp(500, 60_000);
    let max_bytes = req["maxBytes"]
        .as_u64()
        .unwrap_or(12 * 1024 * 1024)
        .min(32 * 1024 * 1024) as usize;
    let binary = req["binary"].as_bool().unwrap_or(false);
    let follow_redirects = req["followRedirects"].as_bool().unwrap_or(false);

    let client = if local {
        if !loopback_http_url(url) || follow_redirects {
            return json!({ "ok": false, "status": 400, "error": "本机桥接仅允许直接访问回环地址" });
        }
        static CLIENT: LazyLock<Result<reqwest::Client>> = LazyLock::new(|| {
            Ok(crate::http_client_builder("")?
                .redirect(reqwest::redirect::Policy::none())
                .build()?)
        });
        match &*CLIENT {
            Ok(client) => client.clone(),
            Err(e) => return json!({ "ok": false, "status": 0, "error": e.1 }),
        }
    } else if follow_redirects {
        match app.redirect_client() {
            Ok(c) => c,
            Err(e) => return json!({ "ok": false, "status": 0, "error": e.1 }),
        }
    } else {
        match app.client() {
            Ok(c) => c,
            Err(e) => return json!({ "ok": false, "status": 0, "error": e.1 }),
        }
    };

    let method = match method_str.as_str() {
        "POST" => reqwest::Method::POST,
        "PUT" => reqwest::Method::PUT,
        "DELETE" => reqwest::Method::DELETE,
        "HEAD" => reqwest::Method::HEAD,
        _ => reqwest::Method::GET,
    };

    let mut builder = client.request(method, url).timeout(Duration::from_millis(timeout_ms));
    if let Some(headers) = req["headers"].as_object() {
        for (k, v) in headers {
            if let Some(val) = v.as_str() {
                builder = builder.header(k.as_str(), val);
            }
        }
    }
    if let Some(form) = req["form"].as_object() {
        let pairs: Vec<(String, String)> = form
            .iter()
            .map(|(k, v)| {
                let s = v
                    .as_str()
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| v.to_string());
                (k.clone(), s)
            })
            .collect();
        builder = builder.form(&pairs);
    } else if let Some(body) = req["body"].as_str() {
        builder = builder.body(body.to_owned());
    } else if !req["json"].is_null() {
        builder = builder.json(&req["json"]);
    }

    let reply = match builder.send().await {
        Ok(r) => r,
        Err(e) => return json!({ "ok": false, "status": 0, "error": e.to_string() }),
    };

    let status = reply.status().as_u16();
    let ok = reply.status().is_success();
    let final_url = reply.url().to_string();
    let mut headers_map = serde_json::Map::new();
    let mut set_cookies = Vec::new();
    for (k, v) in reply.headers() {
        if let Ok(s) = v.to_str() {
            if k.as_str().eq_ignore_ascii_case("set-cookie") {
                set_cookies.push(Value::String(s.to_owned()));
            }
            headers_map.insert(k.as_str().to_ascii_lowercase(), Value::String(s.to_owned()));
        }
    }

    let bytes = match crate::providers::eh::client::bounded(reply, max_bytes).await {
        Ok(b) => b,
        Err(e) => {
            return json!({
                "ok": false,
                "status": status,
                "finalUrl": final_url,
                "headers": headers_map,
                "setCookies": set_cookies,
                "error": e.1,
            });
        }
    };

    if binary {
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        json!({
            "ok": ok,
            "status": status,
            "finalUrl": final_url,
            "headers": headers_map,
            "setCookies": set_cookies,
            "base64": b64,
            "byteLength": bytes.len(),
        })
    } else {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        json!({
            "ok": ok,
            "status": status,
            "finalUrl": final_url,
            "headers": headers_map,
            "setCookies": set_cookies,
            "text": text,
        })
    }
}

async fn exec_http_batch(app: &App, reqs: &[Value], opts: &Value) -> Vec<Value> {
    let max_conc = opts["maxConcurrency"].as_u64().unwrap_or(6).clamp(1, 16) as usize;
    let min_interval_ms = opts["minIntervalMs"].as_u64().unwrap_or(0);
    let abort_on_403 = opts["abortOn403"].as_bool().unwrap_or(false);

    if min_interval_ms == 0 && !abort_on_403 && reqs.len() <= max_conc {
        let futs = reqs.iter().map(|r| exec_http(app, r, false));
        return join_all(futs).await;
    }

    let sem = Arc::new(tokio::sync::Semaphore::new(max_conc));
    let (abort_tx, abort_rx) = tokio::sync::watch::channel(false);
    let abort_tx = Arc::new(abort_tx);
    let futs = reqs.iter().enumerate().map(|(idx, req)| {
        let app = app.clone();
        let req = req.clone();
        let sem = sem.clone();
        let abort_tx = abort_tx.clone();
        let mut abort_rx = abort_rx.clone();
        async move {
            if idx > 0 && min_interval_ms > 0 {
                let delay = Duration::from_millis(min_interval_ms * idx as u64);
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = abort_rx.changed() => {
                        return json!({ "ok": false, "status": 499, "aborted": true, "error": "aborted after 403" });
                    }
                }
            }
            if *abort_rx.borrow() {
                return json!({ "ok": false, "status": 499, "aborted": true, "error": "aborted after 403" });
            }
            let Ok(_permit) = sem.acquire_owned().await else {
                return json!({ "ok": false, "status": 500, "error": "semaphore closed" });
            };
            let resp = exec_http(&app, &req, false).await;
            if abort_on_403 && resp["status"].as_u64() == Some(403) {
                let _ = abort_tx.send(true);
            }
            resp
        }
    });
    join_all(futs).await
}

async fn exec_tcping(host: &str, port: u16, timeout_ms: u64) -> i64 {
    if host.is_empty() {
        return -1;
    }
    let start = Instant::now();
    let target = format!("{host}:{port}");
    match tokio::time::timeout(
        Duration::from_millis(timeout_ms.clamp(200, 15_000)),
        tokio::net::TcpStream::connect(&target),
    )
    .await
    {
        Ok(Ok(_)) => start.elapsed().as_millis() as i64,
        _ => -1,
    }
}
