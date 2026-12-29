use reqwest::{Client, Response, StatusCode};
use serde_json::{Value, json};
use std::path::Path;

struct Server {
    base: String,
    client: Client,
    desktop: bool,
    stop: tokio::sync::oneshot::Sender<()>,
    task: tokio::task::JoinHandle<Result<(), eh_web::Error>>,
    _plugin_dir: tempfile::TempDir,
}

impl Server {
    async fn start(data: &Path, desktop: bool) -> Self {
        let plugin_dir = tempfile::tempdir().unwrap();
        let repo_jm = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("plugin")
            .join("jm");
        let dst = plugin_dir.path().join("jm");
        std::fs::create_dir_all(dst.join("bin").join("windows-x64")).unwrap();
        std::fs::copy(repo_jm.join("manifest.json"), dst.join("manifest.json")).unwrap();
        std::fs::copy(repo_jm.join("plugin.js"), dst.join("plugin.js")).unwrap();
        std::fs::copy(
            repo_jm.join("bin").join("windows-x64").join("jcon.dll"),
            dst.join("bin").join("windows-x64").join("jcon.dll"),
        )
        .unwrap();
        let (ready, address) = tokio::sync::oneshot::channel();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(eh_web::serve_with_plugin_dir(
            data.to_owned(),
            plugin_dir.path().to_owned(),
            "127.0.0.1",
            0,
            desktop,
            |address| {
                let _ = ready.send(address);
            },
            async {
                let _ = stopped.await;
            },
        ));
        let base = format!("http://{}", address.await.unwrap());
        let client = Client::builder().no_proxy().build().unwrap();
        Self {
            base,
            client,
            desktop,
            stop,
            task,
            _plugin_dir: plugin_dir,
        }
    }

    async fn request(&self, path: &str, cookie: &str, body: Option<Value>) -> Response {
        let url = format!("{}{path}", self.base);
        let mut req = match body {
            Some(body) => self.client.post(url).json(&body),
            None => self.client.get(url),
        };
        if self.desktop {
            req = req.header("host", "127.0.0.1:32178");
        }
        if !cookie.is_empty() {
            req = req.header("cookie", cookie);
        }
        req.send().await.unwrap()
    }

    async fn get(&self, path: &str, cookie: &str) -> Value {
        self.request(path, cookie, None)
            .await
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn post(&self, path: &str, cookie: &str, body: Value) -> Response {
        self.request(path, cookie, Some(body)).await
    }

    async fn stop(self) {
        self.stop.send(()).unwrap();
        self.task.await.unwrap().unwrap();
    }
}

fn session_cookie(response: Response) -> String {
    assert_eq!(response.status(), StatusCode::OK);
    response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn ordinary_users_have_private_local_records_and_cannot_enter_the_desktop() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::start(temp.path(), false).await;
    let admin = session_cookie(
        server
            .post("/api/session/setup", "", json!({"password":"654321"}))
            .await,
    );
    let account = |remark, password| json!({"remark":remark,"password":password});
    let alice: Value = server
        .post("/api/admin/users", &admin, account("Alice", "reader123"))
        .await
        .json()
        .await
        .unwrap();
    let bob: Value = server
        .post("/api/admin/users", &admin, account("Bob", "456789"))
        .await
        .json()
        .await
        .unwrap();
    let alice_id = alice["id"].as_str().unwrap();
    let bob_id = bob["id"].as_str().unwrap();
    let alice_dir = temp.path().join("users").join(alice_id);
    let bob_dir = temp.path().join("users").join(bob_id);
    assert!(alice_dir.is_dir() && bob_dir.is_dir());
    assert_eq!(
        server.get("/api/admin/users", &admin).await,
        json!([alice, bob])
    );
    // Duplicate passwords are now allowed across accounts; duplicate usernames are rejected.
    assert_eq!(
        server
            .post(
                "/api/admin/users",
                &admin,
                account("Alice", "otherpass123")
            )
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        server
            .post(
                "/api/admin/users",
                &admin,
                account("admin", "otherpass123")
            )
            .await
            .status(),
        StatusCode::CONFLICT
    );
    // Logging in without username (and without retained session) is rejected.
    assert_eq!(
        server
            .post("/api/session/login", "", json!({"password":"reader123"}))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let alice = session_cookie(
        server
            .post(
                "/api/session/login",
                "",
                json!({"username":"Alice","password":"reader123"}),
            )
            .await,
    );
    let bob = session_cookie(
        server
            .post(
                "/api/session/login",
                "",
                json!({"username":"Bob","password":"456789"}),
            )
            .await,
    );
    assert_eq!(server.get("/api/session", &alice).await["admin"], false);
    assert_eq!(server.get("/api/session", &alice).await["username"], "Alice");

    for path in ["/api/admin/settings", "/api/admin/users", "/api/downloads"] {
        assert_eq!(
            server.request(path, &alice, None).await.status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        server
            .post("/api/downloads?site=jm", &alice, json!({}))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        server
            .post("/api/admin/password", &alice, json!({}))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    let history = |page| json!({"entries":[{"site":"eh","gid":"123","token":"0123456789","title":"Gallery","page":page,"total":10,"time":1}]});
    assert_eq!(
        server
            .post("/api/history", &alice, history(3))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        server.post("/api/history", &bob, history(7)).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        server
            .post(
                "/api/search-history?site=jm",
                &alice,
                json!({"query":"private search"})
            )
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(server.get("/api/history", &alice).await[0]["page"], 3);
    assert_eq!(server.get("/api/history", &bob).await[0]["page"], 7);
    assert_eq!(server.get("/api/history", &admin).await, json!([]));
    assert_eq!(
        server.get("/api/search-history?site=jm", &bob).await,
        json!([])
    );

    // Seed an existing local bookmark to exercise the list and removal without an upstream account.
    let file = alice_dir.join("records.json");
    let mut records: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    records["favorites"] = json!([{"site":"jm","gid":"123","token":"123","title":"Local Gallery"}]);
    std::fs::write(&file, records.to_string()).unwrap();
    assert_eq!(
        server.get("/api/list?type=favorites&site=jm", &alice).await["galleries"][0]["gid"],
        "123"
    );
    assert_eq!(
        server.get("/api/list?type=favorites&site=jm", &bob).await["galleries"],
        json!([])
    );

    let clear = format!("/api/admin/users/{alice_id}/clear-history");
    assert_eq!(
        server.post(&clear, &admin, json!({})).await.status(),
        StatusCode::OK
    );
    assert_eq!(server.get("/api/history", &alice).await, json!([]));
    assert_eq!(
        server.get("/api/search-history?site=jm", &alice).await,
        json!([])
    );
    assert_eq!(server.get("/api/history", &bob).await[0]["page"], 7);
    assert_eq!(
        server.get("/api/favorite/123/456?site=jm", &alice).await["favorited"],
        true
    );
    assert_eq!(
        server
            .post(
                "/api/favorite/123/456?site=jm",
                &alice,
                json!({"favorited":false})
            )
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        server.get("/api/list?type=favorites&site=jm", &alice).await["galleries"],
        json!([])
    );

    // Duplicate passwords are allowed when changing passwords too.
    assert_eq!(
        server
            .post(
                "/api/session/password",
                &alice,
                json!({"current":"reader123","next":"456789"})
            )
            .await
            .status(),
        StatusCode::OK
    );
    let updated = session_cookie(
        server
            .post(
                "/api/session/login",
                "",
                json!({"username":"Alice","password":"456789"}),
            )
            .await,
    );
    assert_eq!(server.get("/api/session", &alice).await["authed"], false);
    assert_eq!(server.get("/api/session", &updated).await["authed"], true);
    let reset = format!("/api/admin/users/{bob_id}/password");
    assert_eq!(
        server
            .post(&reset, &admin, json!({"password":"reset123"}))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(server.get("/api/session", &bob).await["authed"], false);
    let bob = session_cookie(
        server
            .post(
                "/api/session/login",
                "",
                json!({"username":"Bob","password":"reset123"}),
            )
            .await,
    );

    // Test admin rename & duplicate-password user creation.
    assert_eq!(
        server
            .post("/api/admin/username", &admin, json!({"username":"Bob"}))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        server
            .post("/api/admin/username", &admin, json!({"username":"rootadmin"}))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(server.get("/api/session", &admin).await["username"], "rootadmin");

    // Test admin renaming a user & user renaming themselves.
    let rename_bob = format!("/api/admin/users/{bob_id}/rename");
    assert_eq!(
        server
            .post(&rename_bob, &admin, json!({"username":"Alice"}))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        server
            .post(&rename_bob, &admin, json!({"username":"Bobby"}))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(server.get("/api/session", &bob).await["username"], "Bobby");
    assert_eq!(
        server
            .post("/api/session/username", &bob, json!({"username":"rootadmin"}))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        server
            .post("/api/session/username", &bob, json!({"username":"Bob"}))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(server.get("/api/session", &bob).await["username"], "Bob");

    // Test logout expires active session while keeping retained session, then welcome-back re-login
    // issues a new session replacing the old one in both tables, and switch-account expires retained session.
    assert_eq!(
        server.post("/api/session/logout", &bob, json!({})).await.status(),
        StatusCode::OK
    );
    let bob_status = server.get("/api/session", &bob).await;
    assert_eq!(bob_status["authed"], false);
    assert_eq!(bob_status["retained"]["username"], "Bob");
    let bob_reauthed = session_cookie(
        server
            .post("/api/session/login", &bob, json!({"password":"reset123"}))
            .await,
    );
    assert_ne!(bob_reauthed, bob);
    assert_eq!(server.get("/api/session", &bob).await["authed"], false);
    assert!(server.get("/api/session", &bob).await["retained"].is_null());
    assert_eq!(server.get("/api/session", &bob_reauthed).await["authed"], true);

    assert_eq!(
        server.post("/api/session/logout", &bob_reauthed, json!({})).await.status(),
        StatusCode::OK
    );
    assert_eq!(server.get("/api/session", &bob_reauthed).await["retained"]["username"], "Bob");
    assert_eq!(
        server.post("/api/session/switch-account", &bob_reauthed, json!({})).await.status(),
        StatusCode::OK
    );
    assert!(server.get("/api/session", &bob_reauthed).await["retained"].is_null());
    let bob = session_cookie(
        server
            .post(
                "/api/session/login",
                "",
                json!({"username":"Bob","password":"reset123"}),
            )
            .await,
    );

    let admin = session_cookie(
        server
            .post(
                "/api/admin/password",
                &admin,
                json!({"current":"654321","next":"654322"}),
            )
            .await,
    );
    assert_eq!(server.get("/api/session", &bob).await["authed"], true);
    let delete = format!("/api/admin/users/{alice_id}/delete");
    assert_eq!(
        server.post(&delete, &admin, json!({})).await.status(),
        StatusCode::OK
    );
    assert!(!alice_dir.exists());
    assert_eq!(server.get("/api/session", &updated).await["authed"], false);
    // Two distinct users can now share the same password.
    let (one, two) = tokio::join!(
        server.post("/api/admin/users", &admin, account("One", "same123")),
        server.post("/api/admin/users", &admin, account("Two", "same123"))
    );
    assert_eq!(one.status(), StatusCode::OK);
    assert_eq!(two.status(), StatusCode::OK);
    server.stop().await;

    let desktop = Server::start(temp.path(), true).await;
    assert_eq!(
        desktop.get("/api/session", &bob).await,
        json!({"setup":false,"authed":false,"desktopOnly":true,"admin":false,"username":null,"adminUsername":"rootadmin"})
    );
    assert_eq!(
        desktop
            .post(
                "/api/session/login",
                "",
                json!({"username":"Bob","password":"reset123"}),
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    // Desktop console allows password-only admin login even without a retained cookie.
    let admin = session_cookie(
        desktop
            .post(
                "/api/session/login",
                "",
                json!({"password":"654322"}),
            )
            .await,
    );
    assert_eq!(desktop.get("/api/session", &admin).await["admin"], true);
    assert_eq!(desktop.get("/api/session", &admin).await["username"], "rootadmin");
    desktop.stop().await;
}

#[tokio::test]
async fn setup_progress_survives_restart_and_completion() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::start(temp.path(), false).await;
    let admin = session_cookie(
        server
            .post(
                "/api/session/setup",
                "",
                json!({"password":"654321","language":"en"}),
            )
            .await,
    );
    let prefs = server.get("/api/preferences", &admin).await;
    assert_eq!(prefs["language"], "en");
    assert_eq!(prefs["setupStep"], "remote");
    let path = "/api/admin/settings";
    assert_eq!(
        server
            .post(path, &admin, json!({"setupStep":"invalid"}))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    server
        .post(path, &admin, json!({"setupStep":"users"}))
        .await
        .error_for_status()
        .unwrap();
    server.stop().await;

    let server = Server::start(temp.path(), false).await;
    let admin = session_cookie(
        server
            .post(
                "/api/session/login",
                "",
                json!({"username":"admin","password":"654321"}),
            )
            .await,
    );
    assert_eq!(
        server.get("/api/preferences", &admin).await["setupStep"],
        "users"
    );
    server
        .post(path, &admin, json!({"setupStep":"done"}))
        .await
        .error_for_status()
        .unwrap();
    assert_eq!(
        server.get("/api/preferences", &admin).await["setupStep"],
        "done"
    );
    server.stop().await;
}

#[tokio::test]
async fn ordinary_users_v2_dynamic_library_profile_permissions_and_history_isolation() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::start(temp.path(), false).await;
    let admin = session_cookie(
        server
            .post("/api/session/setup", "", json!({"password":"123456"}))
            .await,
    );

    // Create Alice (both dynamicLibrary & dynamicProfile enabled) and Bob (both disabled)
    let alice_created: Value = server
        .post(
            "/api/admin/users",
            &admin,
            json!({
                "remark": "AliceV2",
                "password": "alice_password",
                "sites": ["eh", "ex"],
                "dynamicLibrary": true,
                "dynamicProfile": true
            }),
        )
        .await
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let bob_created: Value = server
        .post(
            "/api/admin/users",
            &admin,
            json!({
                "remark": "BobV2",
                "password": "bob_password",
                "sites": ["eh"],
                "dynamicLibrary": false,
                "dynamicProfile": false
            }),
        )
        .await
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let bob_id = bob_created["id"].as_str().unwrap().to_owned();
    assert_eq!(alice_created["dynamicLibrary"], true);
    assert_eq!(alice_created["dynamicProfile"], true);
    assert_eq!(bob_created["dynamicLibrary"], false);
    assert_eq!(bob_created["dynamicProfile"], false);

    let alice = session_cookie(
        server
            .post(
                "/api/session/login",
                "",
                json!({"username":"AliceV2","password":"alice_password"}),
            )
            .await,
    );
    let bob = session_cookie(
        server
            .post(
                "/api/session/login",
                "",
                json!({"username":"BobV2","password":"bob_password"}),
            )
            .await,
    );

    // 1. /api/preferences exposes exact per-user 2.0 permissions
    let alice_prefs = server.get("/api/preferences", &alice).await;
    assert_eq!(alice_prefs["permissions"]["dynamicLibrary"], true);
    assert_eq!(alice_prefs["permissions"]["dynamicProfile"], true);
    let bob_prefs = server.get("/api/preferences", &bob).await;
    assert_eq!(bob_prefs["permissions"]["dynamicLibrary"], false);
    assert_eq!(bob_prefs["permissions"]["dynamicProfile"], false);

    // 2. Bob (dynamicLibrary=false, dynamicProfile=false) gets 403 on dynamic library & profile endpoints
    for path in [
        "/api/recommendations",
        "/api/ugi/stats",
        "/api/profile/status",
        "/api/preferences/profile",
    ] {
        assert_eq!(
            server.request(path, &bob, None).await.status(),
            StatusCode::FORBIDDEN,
            "Bob must be blocked from {path}"
        );
    }
    assert_eq!(
        server
            .post(
                "/api/reading/progress",
                &bob,
                json!({"workId":"eh:1","totalPages":30,"viewedPages":[1,2,3],"activeExit":true}),
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    // 3. Alice (dynamicLibrary=true, dynamicProfile=true) can use 2.0 endpoints & build her own isolated profile
    assert_eq!(
        server.request("/api/ugi/stats", &alice, None).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        server
            .post(
                "/api/reading/progress",
                &alice,
                json!({
                    "eventId": "alice_ev_1",
                    "workId": "eh:777",
                    "totalPages": 30,
                    "viewedPages": (1..=22).collect::<Vec<u32>>(),
                    "activeExit": true,
                    "tags": ["female:kemonomimi"],
                    "authors": ["alice_fav_artist"]
                }),
            )
            .await
            .status(),
        StatusCode::OK
    );
    let alice_prof = server.get("/api/profile/status", &alice).await;
    let admin_prof = server.get("/api/profile/status", &admin).await;
    assert_eq!(alice_prof["profile"]["validSampleCount"], 1);
    assert_eq!(admin_prof["profile"]["validSampleCount"], 0, "Alice's profile must NEVER affect admin");

    // 4. Reading history isolation & site permission enforcement
    assert_eq!(
        server
            .post(
                "/api/history",
                &admin,
                json!({"entries":[{"site":"eh","gid":"100","token":"0123456789","title":"[AdminArt] Admin Book","page":20,"total":24,"time":1000}]}),
            )
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        server
            .post(
                "/api/history",
                &alice,
                json!({"entries":[{"site":"ex","gid":"200","token":"0123456789","title":"[AliceArt] Alice Book","thumb":"https://example.test/a.jpg","page":15,"total":24,"time":2000}]}),
            )
            .await
            .status(),
        StatusCode::OK
    );
    // Bob only has site ["eh"], so writing "ex" history must be rejected with 403!
    assert_eq!(
        server
            .post(
                "/api/history",
                &bob,
                json!({"entries":[{"site":"ex","gid":"300","token":"0123456789","title":"[BobArt] Forbidden Site","page":5,"total":20,"time":3000}]}),
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let alice_hist = server.get("/api/history", &alice).await;
    let admin_hist = server.get("/api/history", &admin).await;
    let bob_hist = server.get("/api/history", &bob).await;
    assert_eq!(alice_hist.as_array().unwrap().len(), 1);
    assert_eq!(alice_hist[0]["gid"], "200");
    assert_eq!(alice_hist[0]["thumb"], "https://example.test/a.jpg");
    assert_eq!(admin_hist.as_array().unwrap().len(), 1);
    assert_eq!(admin_hist[0]["gid"], "100");
    assert_eq!(bob_hist, json!([]));

    // 5. Admin dynamically grants dynamicLibrary=true (keeping dynamicProfile=false) to Bob
    assert_eq!(
        server
            .post(
                &format!("/api/admin/users/{bob_id}/permissions"),
                &admin,
                json!({"sites":["eh"],"dynamicLibrary":true,"dynamicProfile":false}),
            )
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        server.request("/api/ugi/stats", &bob, None).await.status(),
        StatusCode::OK
    );
    let bob_rec = server.get("/api/recommendations", &bob).await;
    assert_eq!(bob_rec["personalizationActive"], false);
    assert_eq!(bob_rec["profileMode"], "GENERAL");
    assert_eq!(
        server.request("/api/profile/status", &bob, None).await.status(),
        StatusCode::FORBIDDEN
    );

    server.stop().await;
}
