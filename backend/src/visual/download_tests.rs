use super::*;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

// These hosts cannot resolve directly: both the initial request and each CDN
// redirect have to go through the proxy saved by the Network settings API.
const TEST_MODEL: DownloadSpec = DownloadSpec {
    url: "http://models.invalid/model",
    size: 5,
    sha256: "9372c470eeadd5ecd9c3c74c2b3cb633f8e2f2fad799250a0f70d652b6b825e4",
};
const TEST_ZIP: DownloadSpec = DownloadSpec {
    url: "http://releases.invalid/runtime.zip",
    size: 309,
    sha256: "95f09124d0d23dd23c0da63b7d7f1cee1f39d195dae76c148ffa2837f9fd3db6",
};

// DEFLATE archive: onnxruntime-win-x64-1.20.1/lib/onnxruntime.dll = b"dll" * 34000.
const ZIP_BASE64: &str = concat!(
    "UEsDBBQAAAAIAAAAIQAI6J6odwAAAHCOAQAuAAAAb25ueHJ1bnRpbWUtd2luLXg2NC0xLjIwLjEv",
    "bGliL29ubnhydW50aW1lLmRsbO3CoQ0AAAACoGeN/p+9wgYjbVRVVVVVVVVVVVVVVVVVVVVVVVVV",
    "VVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVV",
    "VVVVVVVVVVVVVVVVVVVVVVVVVVVV1c8BUEsBAhQAFAAAAAgAAAAhAAjonqh3AAAAcI4BAC4AAAAA",
    "AAAAAAAAAIABAAAAAG9ubnhydW50aW1lLXdpbi14NjQtMS4yMC4xL2xpYi9vbm54cnVudGltZS5k",
    "bGxQSwUGAAAAAAEAAQBcAAAAwwAAAAAA",
);

fn redirect(status: StatusCode, location: &str) -> Response {
    (status, [(header::LOCATION, location)]).into_response()
}

async fn mock_proxy(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{addr}")
}

async fn upstream(uri: Uri) -> Response {
    use StatusCode as S;
    match uri.path() {
        "/model" => redirect(S::FOUND, "http://cdn.invalid/weights"),
        "/weights" => "model".into_response(),
        "/runtime.zip" => redirect(S::TEMPORARY_REDIRECT, "http://assets.invalid/archive"),
        "/archive" => STANDARD.decode(ZIP_BASE64).unwrap().into_response(),
        "/loop" => redirect(S::FOUND, "/loop"),
        "/bad" => "wrong".into_response(),
        "/short" => "mod".into_response(),
        "/long" => "models".into_response(),
        "/hops/0" => "model".into_response(),
        path if path.starts_with("/hops/") => {
            let n: u32 = path[6..].parse().unwrap();
            let status = if n % 2 == 0 {
                S::FOUND
            } else {
                S::TEMPORARY_REDIRECT
            };
            redirect(status, &format!("/hops/{}", n - 1))
        }
        _ => S::NOT_FOUND.into_response(),
    }
}

async fn post(app: &crate::App, path: &str, cookie: &str, body: Value) -> Result<Response> {
    let req = Request::post(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie)
        .body(Body::from(body.to_string()))
        .unwrap();
    crate::handle(
        app,
        true,
        false,
        false,
        "127.0.0.1:1234".parse().unwrap(),
        req,
    )
    .await
}

#[tokio::test]
async fn download_api_follows_302_and_307_via_current_network_proxy_only() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = crate::tests::test_app(&dir, crate::config_with_defaults(json!({"proxy":""})));
    let svc = Arc::get_mut(&mut Arc::get_mut(&mut app).unwrap().visual).unwrap();
    svc.model = TEST_MODEL;
    svc.runtime_zip = TEST_ZIP;
    let external_runtime = svc.is_runtime_ready();

    let setup = post(&app, "/api/session/setup", "", json!({"password":"123456"}))
        .await
        .unwrap();
    let cookie = setup.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let failed_proxy =
        mock_proxy(Router::new().fallback(|| async { StatusCode::SERVICE_UNAVAILABLE })).await;
    post(
        &app,
        "/api/admin/settings",
        cookie,
        json!({"proxy": failed_proxy}),
    )
    .await
    .unwrap();
    let err = post(&app, "/api/visual/model/download", cookie, json!({}))
        .await
        .unwrap_err();
    assert_eq!(err.0, 502);
    assert!(err.1.contains("HTTP 503"), "{err:?}");
    assert!(!app.visual.model_path().exists());
    assert!(!app.visual.status().downloading);

    let proxy = mock_proxy(Router::new().fallback(upstream)).await;
    post(&app, "/api/admin/settings", cookie, json!({"proxy": proxy}))
        .await
        .unwrap();
    let response = post(&app, "/api/visual/model/download", cookie, json!({}))
        .await
        .unwrap();
    let body: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
    assert_eq!(body["ok"], true);
    assert_eq!(body["model"]["ready"], true);
    assert!(app.visual.status().last_error.is_none());
    assert_eq!(fs::read(app.visual.model_path()).unwrap(), b"model");
    if !external_runtime {
        assert_eq!(
            fs::read(app.visual.runtime_dll_path()).unwrap(),
            b"dll".repeat(34000)
        );
    }
    let global = app
        .client()
        .unwrap()
        .get(TEST_MODEL.url)
        .send()
        .await
        .unwrap();
    assert_eq!(global.status(), StatusCode::FOUND);
}

#[tokio::test]
async fn follows_ten_mixed_redirects_but_rejects_eleven_and_loops() {
    let proxy = mock_proxy(Router::new().fallback(upstream)).await;
    let dir = tempfile::tempdir().unwrap();
    let mut svc = VisualEmbedderService::open_dir(dir.path().into());
    atomic_write_file(svc.runtime_dll_path(), &b"dll".repeat(34000)).unwrap();
    for url in [
        "http://models.invalid/hops/11",
        "http://models.invalid/loop",
    ] {
        svc.model = DownloadSpec { url, ..TEST_MODEL };
        let err = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            svc.download_model_and_runtime(&proxy),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert!(err.1.contains("重定向"), "{err:?}");
        assert!(!svc.model_path().exists());
    }
    svc.model.url = "http://models.invalid/hops/10";
    svc.download_model_and_runtime(&proxy).await.unwrap();
    assert_eq!(fs::read(svc.model_path()).unwrap(), b"model");
}

#[tokio::test]
async fn failed_verification_never_replaces_existing_model_or_installs_dll() {
    let proxy = mock_proxy(Router::new().fallback(upstream)).await;
    let dir = tempfile::tempdir().unwrap();
    let mut svc = VisualEmbedderService::open_dir(dir.path().into());
    atomic_write_file(svc.model_path(), b"old").unwrap();
    for (url, message) in [
        ("http://models.invalid/bad", "SHA256"),
        ("http://models.invalid/short", "大小"),
        ("http://models.invalid/long", "大小"),
        ("http://models.invalid/missing", "HTTP 404"),
    ] {
        svc.model = DownloadSpec { url, ..TEST_MODEL };
        let err = svc.download_model_and_runtime(&proxy).await.unwrap_err();
        assert!(err.1.contains(message), "{err:?}");
        assert_eq!(fs::read(svc.model_path()).unwrap(), b"old");
        assert!(!svc.status().downloading);
    }
    if !svc.is_runtime_ready() {
        svc.model = TEST_MODEL;
        svc.runtime_zip = DownloadSpec {
            sha256: TEST_MODEL.sha256,
            ..TEST_ZIP
        };
        let err = svc.download_model_and_runtime(&proxy).await.unwrap_err();
        assert!(err.1.contains("ONNX Runtime SHA256"), "{err:?}");
        assert_eq!(fs::read(svc.model_path()).unwrap(), b"model");
        assert!(!svc.runtime_dll_path().exists());
    }
}

#[test]
fn extracts_only_the_requested_dll_from_an_intact_archive() {
    let zip = STANDARD.decode(ZIP_BASE64).unwrap();
    let dll = extract_zip_member(&zip, "onnxruntime.dll").unwrap();
    assert_eq!(dll, b"dll".repeat(34000));
    assert!(extract_zip_member(&zip, "runtime.dll").is_none());
    assert!(extract_zip_member(&zip[..zip.len() - 1], "onnxruntime.dll").is_none());
}
