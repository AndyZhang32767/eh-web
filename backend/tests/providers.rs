use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::oneshot;

async fn spawn_server(
    dir: &Path,
    plugin_dir: &Path,
) -> (String, oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
    let (tx_addr, rx_addr) = oneshot::channel();
    let (tx_stop, rx_stop) = oneshot::channel();
    let data = dir.to_path_buf();
    let pdir = plugin_dir.to_path_buf();
    let handle = tokio::spawn(async move {
        let _ = eh_web::serve_with_plugin_dir(
            data,
            pdir,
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

fn copy_plugin_from_repo(id: &str, dst_root: &Path) {
    let repo_plugin = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("plugin")
        .join(id);
    let dst = dst_root.join(id);
    std::fs::create_dir_all(dst.join("assets")).unwrap();
    std::fs::copy(repo_plugin.join("manifest.json"), dst.join("manifest.json")).unwrap();
    std::fs::copy(repo_plugin.join("plugin.js"), dst.join("plugin.js")).unwrap();
    let native_dir = repo_plugin.join("bin").join("windows-x64");
    if native_dir.is_dir() {
        std::fs::create_dir_all(dst.join("bin").join("windows-x64")).unwrap();
        for entry in std::fs::read_dir(&native_dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                std::fs::copy(
                    &path,
                    dst.join("bin")
                        .join("windows-x64")
                        .join(path.file_name().unwrap()),
                )
                .unwrap();
            }
        }
    }
    for entry in std::fs::read_dir(repo_plugin.join("assets")).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            std::fs::copy(&path, dst.join("assets").join(path.file_name().unwrap())).unwrap();
        }
    }
}

async fn setup_admin(client: &reqwest::Client, base: &str) -> String {
    let setup = client
        .post(format!("{base}/api/session/setup"))
        .json(&json!({"password": "123456"}))
        .send()
        .await
        .unwrap();
    assert_eq!(setup.status(), 200);
    setup
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|s| s.split(';').next())
        .collect::<Vec<_>>()
        .join("; ")
}

#[tokio::test]
async fn base_server_without_plugins_loads_only_builtin_eh_and_ex() {
    let dir = tempfile::tempdir().unwrap();
    let plugin_dir = tempfile::tempdir().unwrap();
    let (base, stop, handle) = spawn_server(dir.path(), plugin_dir.path()).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let cookie = setup_admin(&client, &base).await;

    let res: Value = client
        .get(format!("{base}/api/providers?all=1"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ids: Vec<&str> = res["providers"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["id"].as_str())
        .collect();
    assert_eq!(ids, vec!["eh", "ex"]);

    // Plugin channel switching persists between stable (main) and beta (dev-v2)
    let ch: Value = client
        .post(format!("{base}/api/admin/plugins/channel"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({"channel": "beta"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ch["ok"], true);
    assert_eq!(ch["channel"], "beta");
    assert_eq!(ch["branch"], "dev-v2");

    let status: Value = client
        .get(format!("{base}/api/admin/plugins?fetch=0"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["channel"], "beta");
    assert_eq!(status["branch"], "dev-v2");
    assert_eq!(status["installed"].as_array().unwrap().len(), 0);

    let _ = stop.send(());
    let _ = handle.await;
}

#[tokio::test]
async fn dynamic_plugins_load_at_startup_serve_assets_and_hot_unload_rescan() {
    let dir = tempfile::tempdir().unwrap();
    let plugin_dir = tempfile::tempdir().unwrap();
    for id in ["nh", "jm", "ht"] {
        copy_plugin_from_repo(id, plugin_dir.path());
    }

    let (base, stop, handle) = spawn_server(dir.path(), plugin_dir.path()).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let cookie = setup_admin(&client, &base).await;

    // 1. GET /api/providers?all=1 returns built-in EH/EX + dynamically loaded HT/JM/NH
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
    assert_eq!(ids, vec!["eh", "ex", "ht", "jm", "nh"]);
    assert_eq!(providers[0]["metadata"]["theme"]["defaultTheme"], "eh-classic");
    assert_eq!(providers[1]["metadata"]["theme"]["defaultTheme"], "ex-classic");
    assert_eq!(providers[2]["capabilities"]["favorites"]["localOnly"], true);

    // Every provider exposes declarative `capabilities.auth.ui` + `style`, and plugins report their packaged version
    for p in providers {
        let id = p["id"].as_str().unwrap();
        let ui = &p["capabilities"]["auth"]["ui"];
        assert!(ui.is_object(), "missing auth.ui on {id}");
        assert!(ui["title"].as_str().is_some_and(|s| !s.is_empty()), "empty auth.ui.title on {id}");
        assert!(ui["style"]["layout"].as_str().is_some(), "missing auth.ui.style.layout on {id}");
        assert!(ui["style"]["dialogWidth"].as_str().is_some(), "missing auth.ui.style.dialogWidth on {id}");
        if !matches!(id, "eh" | "ex") {
            let manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugin").join(id).join("manifest.json")
            ).unwrap()).unwrap();
            assert_eq!(p["metadata"]["version"], manifest["version"]);
            assert!(p["capabilities"]["community"]["popularity"]["field"].is_string());
        }
        // Verify declared `languageFilterMode` and `categoryStandard` across all 5 providers
        match id {
            "eh" | "ex" => {
                assert_eq!(p["capabilities"]["search"]["languageFilterMode"], "tag");
                assert_eq!(p["capabilities"]["catalog"]["categoryStandard"], "eh");
            }
            "ht" => {
                assert_eq!(p["capabilities"]["search"]["languageFilterMode"], "advanced");
                assert_eq!(p["capabilities"]["catalog"]["categoryStandard"], "eh");
            }
            "nh" => {
                assert_eq!(p["capabilities"]["search"]["languageFilterMode"], "advanced");
                assert_eq!(p["capabilities"]["catalog"]["categoryStandard"], "norm");
            }
            "jm" => {
                assert_eq!(p["capabilities"]["search"]["languageFilterMode"], "unsupported");
                assert_eq!(p["capabilities"]["catalog"]["categoryStandard"], "norm");
            }
            _ => {}
        }
    }

    // 1b. Reorder displayed providers via POST /api/providers/order and verify /providers & /preferences
    let ord_res: Value = client
        .post(format!("{base}/api/providers/order"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({"order": ["jm", "ex", "ht", "nh", "eh"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ord_res["ok"], true);
    assert_eq!(ord_res["order"], json!(["jm", "ex", "ht", "nh", "eh"]));

    let reordered: Value = client
        .get(format!("{base}/api/providers?all=1"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let reordered_ids: Vec<&str> = reordered["providers"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["id"].as_str())
        .collect();
    assert_eq!(reordered_ids, vec!["jm", "ex", "ht", "nh", "eh"]);

    let prefs: Value = client
        .get(format!("{base}/api/preferences"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(prefs["allowedSites"], json!(["jm", "ex", "ht", "nh", "eh"]));

    // Restore original order for downstream assertions in this test
    let _ = client
        .post(format!("{base}/api/providers/order"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({"order": ["eh", "ex", "ht", "jm", "nh"]}))
        .send()
        .await
        .unwrap();

    // 2. Plugin static assets are served cleanly via /api/plugins/:id/assets/:file
    let asset = client
        .get(format!("{base}/api/plugins/nh/assets/nh.svg"))
        .send()
        .await
        .unwrap();
    assert_eq!(asset.status(), 200);
    assert_eq!(asset.headers()["content-type"], "image/svg+xml");

    // 3. Toggle provider disable/enable and verify persistence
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
    assert_eq!(active_ids, vec!["eh", "ex", "jm", "nh"]);

    let on = client
        .post(format!("{base}/api/providers/ht/toggle"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({"enabled": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(on.status(), 200);

    // 4. Configure unified search weights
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

    // 5. Parse links across dynamically loaded plugins via unified LinkParser API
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

    // 6. Hot-uninstall a plugin (unloads DLL and removes directory) and verify removal
    let uninst: Value = client
        .post(format!("{base}/api/admin/plugins/uninstall"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({"id": "ht"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(uninst["ok"], true);
    assert!(!plugin_dir.path().join("ht").exists());

    let after_uninst: Value = client
        .get(format!("{base}/api/providers?all=1"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let after_ids: Vec<&str> = after_uninst["providers"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["id"].as_str())
        .collect();
    assert_eq!(after_ids, vec!["eh", "ex", "jm", "nh"]);

    // 7. Re-place plugin files and hot-rescan to load it back without restarting server
    copy_plugin_from_repo("ht", plugin_dir.path());
    let rescan: Value = client
        .post(format!("{base}/api/admin/plugins/rescan"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rescan["ok"], true);

    let after_rescan: Value = client
        .get(format!("{base}/api/providers?all=1"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut rescan_ids: Vec<&str> = after_rescan["providers"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["id"].as_str())
        .collect();
    rescan_ids.sort_unstable();
    assert_eq!(rescan_ids, vec!["eh", "ex", "ht", "jm", "nh"]);

    let _ = stop.send(());
    let _ = handle.await;
}
