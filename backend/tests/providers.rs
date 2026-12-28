use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::oneshot;

async fn spawn_server(dir: &std::path::Path) -> (String, oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
    let (tx_addr, rx_addr) = oneshot::channel();
    let (tx_stop, rx_stop) = oneshot::channel();
    let data = dir.to_path_buf();
    let handle = tokio::spawn(async move {
        let _ = eh_web::serve(
            data,
            "127.0.0.1",
            0,
            false,
            move |addr| {
                let _ = tx_addr.send(addr);
            },
            async move {
                let _ = rx_stop.await;
            },
        )
        .await;
    });
    let addr = tokio::time::timeout(Duration::from_secs(5), rx_addr)
        .await
        .expect("server start timeout")
        .expect("server address");
    (format!("http://{addr}"), tx_stop, handle)
}

#[tokio::test]
async fn provider_discovery_toggle_weights_and_link_parser_api() {
    let dir = tempfile::tempdir().unwrap();
    let (base, stop, handle) = spawn_server(dir.path()).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap();

    // Initialize admin passcode
    let setup = client
        .post(format!("{base}/api/session/setup"))
        .json(&json!({"password": "123456"}))
        .send()
        .await
        .unwrap();
    assert_eq!(setup.status(), 200);
    let cookie = setup
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|s| s.split(';').next())
        .collect::<Vec<_>>()
        .join("; ");

    // 1. GET /api/providers?all=1 returns all 5 registered providers with metadata & capabilities
    let res: Value = client
        .get(format!("{base}/api/providers?all=1"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let providers = res["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 5);
    let ids: Vec<&str> = providers.iter().filter_map(|p| p["id"].as_str()).collect();
    assert_eq!(ids, vec!["eh", "ex", "nh", "jm", "ht"]);
    assert_eq!(providers[0]["metadata"]["theme"]["defaultTheme"], "eh-classic");
    assert_eq!(providers[1]["metadata"]["theme"]["defaultTheme"], "ex-classic");
    assert_eq!(providers[4]["capabilities"]["favorites"]["localOnly"], true);

    // 2. Toggle provider disable/enable and verify persistence + non-empty guard
    let off = client
        .post(format!("{base}/api/providers/ht/toggle"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({"enabled": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(off.status(), 200);

    let active: Value = client
        .get(format!("{base}/api/providers"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let active_ids: Vec<&str> = active["providers"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["id"].as_str())
        .collect();
    assert_eq!(active_ids, vec!["eh", "ex", "nh", "jm"]);

    // Re-enable Hitomi
    let on = client
        .post(format!("{base}/api/providers/ht/toggle"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({"enabled": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(on.status(), 200);

    // 3. Configure unified search weights
    let w_res: Value = client
        .post(format!("{base}/api/providers/weights"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({"weights": {"eh": 1.8, "ht": 1.5}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(w_res["ok"], true);
    assert_eq!(w_res["weights"]["eh"], 1.8);
    assert_eq!(w_res["weights"]["ht"], 1.5);

    // 4. Parse links across providers via unified LinkParser API
    let link_res: Value = client
        .post(format!("{base}/api/providers/parse-link"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({"text": "https://hitomi.la/doujinshi/test-4017044.html"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(link_res["matched"], true);
    assert_eq!(link_res["pasteKey"], "ht-4017044");

    let _ = stop.send(());
    let _ = handle.await;
}
