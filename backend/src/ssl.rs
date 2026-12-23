use super::*;
use axum::extract::connect_info::Connected;
use axum_server::{
    AddrListener, Address, Handle, Server,
    tls_rustls::{RustlsAcceptor, RustlsConfig},
};
use ipnet::Ipv4Net;
use std::{io::Write, net::IpAddr, time::Duration};
use tokio::net::{TcpListener, TcpStream};

type Generation = u64;

#[derive(Clone)]
struct ListenerAddress(SocketAddr);

impl Address for ListenerAddress {
    type Stream = TcpStream;
    type Listener = SharedListener;
}

impl Connected<ListenerAddress> for SocketAddr {
    fn connect_info(address: ListenerAddress) -> Self {
        address.0
    }
}

// Keep the same Tokio listener during a same-port restart. Duplicating and
// registering a Windows socket handle can interrupt its I/O completion events.
#[derive(Clone)]
struct SharedListener(Arc<TcpListener>);

impl AddrListener<TcpStream, ListenerAddress> for SharedListener {
    async fn bind_to(address: ListenerAddress) -> io::Result<Self> {
        Ok(Self(Arc::new(TcpListener::bind(address.0).await?)))
    }

    async fn accept_stream(&self) -> io::Result<(TcpStream, ListenerAddress)> {
        let (stream, address) = self.0.accept().await?;
        Ok((stream, ListenerAddress(address)))
    }

    fn get_local_addr(&self) -> io::Result<ListenerAddress> {
        self.0.local_addr().map(ListenerAddress)
    }
}

struct Listener {
    address: SocketAddr,
    socket: SharedListener,
    handle: Handle<ListenerAddress>,
}

#[derive(Default)]
pub(super) struct Ssl {
    active: Option<Listener>,
    http_networks: Vec<Ipv4Net>,
    revision: Generation,
    failure: Option<String>,
}

impl Ssl {
    pub(super) fn tray_info(&self) -> (bool, Option<u16>, Option<String>) {
        (
            self.active.is_some(),
            self.active.as_ref().map(|listener| listener.address.port()),
            self.failure.clone(),
        )
    }
}

impl Drop for Ssl {
    fn drop(&mut self) {
        if let Some(listener) = &self.active {
            listener.handle.shutdown();
        }
    }
}

pub(super) fn defaults() -> Value {
    json!({"enabled": false, "origin": "", "port": 8443, "nginx": false, "redirect":false, "httpNetworks":"", "certificate": null})
}

fn parse_http_networks(raw: &str) -> Result<Vec<Ipv4Net>> {
    let mut networks = Vec::new();
    for (index, line) in raw.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        // Reject host bits instead of silently broadening a mistyped exception.
        let network = line
            .parse::<Ipv4Net>()
            .ok()
            .filter(|net| net.addr() == net.network())
            .ok_or_else(|| {
                error(400, format!("第 {} 行不是有效的 IPv4 网段，请输入网络地址和前缀长度", index + 1))
            })?;
        networks.push(network);
    }
    Ok(networks)
}

fn allows_http(networks: &[Ipv4Net], peer: IpAddr) -> bool {
    match peer.to_canonical() {
        IpAddr::V4(ip) => networks.iter().any(|net| net.contains(&ip)),
        IpAddr::V6(_) => false,
    }
}

pub(super) async fn redirect(app: &App, peer: IpAddr, uri: &axum::http::Uri) -> Option<Response> {
    let ssl = app.ssl.lock().await;
    let cfg = app.config.lock().unwrap();
    let settings = &cfg["sslAccess"];
    if settings["enabled"] != true || settings["redirect"] != true {
        return (cfg["remoteAccess"]["enabled"] != true)
            .then(|| StatusCode::SERVICE_UNAVAILABLE.into_response());
    }
    if ssl.active.is_none() {
        return Some(StatusCode::SERVICE_UNAVAILABLE.into_response());
    }
    if allows_http(&ssl.http_networks, peer) {
        return None;
    }
    let path = uri.path_and_query().map_or("/", |path| path.as_str());
    let target = format!("{}{}", string(&settings["origin"]), path);
    Some(
        (
            StatusCode::TEMPORARY_REDIRECT,
            [
                (header::LOCATION, target.as_str()),
                (header::CACHE_CONTROL, "no-store"),
            ],
        )
            .into_response(),
    )
}

fn origin(raw: &str, default_port: u16) -> Result<String> {
    let invalid = || {
        error(
            400,
            "请输入 HTTPS 外部访问地址，例如 https://gallery.example.com:8443",
        )
    };
    let url = Url::parse(raw.trim()).map_err(|_| invalid())?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    let authority = raw.trim().trim_end_matches('/');
    let explicit_port = authority
        .rsplit_once(':')
        .is_some_and(|(_, port)| port.parse::<u16>().is_ok());
    let port = if explicit_port {
        url.port_or_known_default()
            .filter(|port| *port != 0)
            .ok_or_else(invalid)?
    } else {
        default_port
    };
    Ok(format!(
        "https://{}:{}",
        url.host().ok_or_else(invalid)?,
        port
    ))
}

fn certificate_paths(app: &App, id: &Value) -> Option<(PathBuf, PathBuf)> {
    let id = string(id);
    if !matches(r"^[0-9a-f]{32}$", id) {
        return None;
    }
    let dir = app.dir.join("ssl").join(id);
    Some((dir.join("certificate.pem"), dir.join("key.pem")))
}

fn resolve_origin(
    raw: &str,
    port: u16,
    nginx: bool,
    previous_port: Option<u16>,
    previous_nginx: bool,
) -> Result<String> {
    let resolved = origin(raw, if nginx { 443 } else { port })?;
    if !nginx
        && !previous_nginx
        && let Some(prev_port) = previous_port
        && prev_port != port
        && let Ok(url) = Url::parse(&resolved)
        && url.port_or_known_default() == Some(prev_port)
        && let Some(host) = url.host()
    {
        return Ok(format!("https://{host}:{port}"));
    }
    Ok(resolved)
}

#[test]
fn external_port_defaults_to_listener_and_respects_explicit_ports() {
    assert_eq!(
        origin("https://example.org", 8443).unwrap(),
        "https://example.org:8443"
    );
    assert_eq!(
        origin("https://example.org:443/", 8443).unwrap(),
        "https://example.org:443"
    );
    assert!(origin("https://example.org:0", 8443).is_err());
    assert_eq!(
        resolve_origin("https://example.org:8443", 9443, false, Some(8443), false).unwrap(),
        "https://example.org:9443"
    );
    assert_eq!(
        resolve_origin("https://example.org:443", 9443, false, Some(8443), false).unwrap(),
        "https://example.org:443"
    );
    assert_eq!(
        resolve_origin("https://example.org:8443", 9443, true, Some(8443), true).unwrap(),
        "https://example.org:8443"
    );
}

fn store_pem(dir: &Path, name: &str, data: &[u8]) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    file.persist(dir.join(name)).map_err(|e| e.error)?;
    Ok(())
}

pub(super) async fn settings(app: &App, local: bool) -> Value {
    let ssl = app.ssl.lock().await;
    let cfg = app.config();
    let value = &cfg["sslAccess"];
    json!({"enabled":value["enabled"],"origin":value["origin"],"port":value["port"],
        "nginx":value["nginx"],"redirect":value["redirect"],"httpNetworks":value["httpNetworks"],"httpPort":cfg["remoteAccess"]["port"],
        "hasCertificate":value["certificate"].is_string(),
        "running":ssl.active.is_some(),"canManage":local,"error":ssl.failure})
}

pub(super) async fn revision(app: &App, generation: Option<Generation>) -> Response {
    let ssl = app.ssl.lock().await;
    let retired = generation.is_some_and(|generation| generation != ssl.revision);
    let cfg = app.config();
    no_store(json!({"revision":ssl.revision,"retired":retired,
        "origin":if retired && ssl.active.is_some() { cfg["sslAccess"]["origin"].as_str() } else { None }}))
}

pub(super) fn no_store(value: Value) -> Response {
    (
        [(header::CACHE_CONTROL, "private, no-store")],
        axum::Json(value),
    )
        .into_response()
}

pub(super) async fn live(app: &App, generation: Generation) -> bool {
    app.ssl.lock().await.revision == generation
}

pub(super) async fn apply(app: &App, input: &Value, persist: bool) -> Result<()> {
    let mut ssl = app.ssl.lock().await;
    let cfg = app.config();
    let previous = &cfg["sslAccess"];
    let enabled = input["enabled"]
        .as_bool()
        .ok_or_else(|| error(400, "SSL 设置无效"))?;
    let nginx = input["nginx"]
        .as_bool()
        .ok_or_else(|| error(400, "SSL 设置无效"))?;
    let port = input["port"]
        .as_u64()
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port != 0 && *port != app.local_port)
        .ok_or_else(|| error(400, "请输入 1–65535 之间且与本机管理端口不同的端口"))?;
    let raw_origin = string(&input["origin"]);
    let redirect = enabled && input.get("redirect").unwrap_or(&previous["redirect"]) == true;
    let raw_networks = input
        .get("httpNetworks")
        .unwrap_or(&previous["httpNetworks"])
        .as_str()
        .ok_or_else(|| error(400, "SSL 设置无效"))?;
    let http_networks = parse_http_networks(raw_networks)?;
    let previous_port = previous["port"].as_u64().and_then(|p| u16::try_from(p).ok());
    let previous_nginx = previous["nginx"] == true;
    let origin = if enabled || !raw_origin.trim().is_empty() {
        resolve_origin(raw_origin, port, nginx, previous_port, previous_nginx)?
    } else {
        String::new()
    };
    if enabled && string(&cfg["passwordHash"]).is_empty() {
        return Err(error(409, "请先设置访问密码"));
    }
    let revision = ssl.revision + 1;
    let mut certificate = previous["certificate"].clone();
    let mut staged = None;
    let mut next = None;
    if enabled {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let invalid = |_| {
            error(
                400,
                "无法加载 PEM 证书和私钥，请检查证书顺序、格式以及私钥是否匹配",
            )
        };
        let tls = if let Some(files) = input.get("files") {
            let cert = string(&files["certificate"]).trim();
            let key = string(&files["key"]).trim();
            let chain = string(&files["chain"]).trim();
            if cert.is_empty()
                || key.is_empty()
                || cert.len() + key.len() + chain.len() > 384 * 1024
            {
                return Err(error(
                    400,
                    "请上传 PEM 站点证书和私钥，可附加中间证书链，合计最多 384 KiB",
                ));
            }
            let bundle = format!("{cert}\n{chain}\n");
            let tls = RustlsConfig::from_pem(bundle.as_bytes().to_vec(), key.as_bytes().to_vec())
                .await
                .map_err(invalid)?;
            let root = app.dir.join("ssl");
            fs::create_dir_all(&root)?;
            let id = uuid::Uuid::new_v4().simple().to_string();
            let dir = tempfile::Builder::new()
                .prefix(&id)
                .rand_bytes(0)
                .tempdir_in(&root)?;
            store_pem(dir.path(), "certificate.pem", bundle.as_bytes())?;
            store_pem(dir.path(), "key.pem", key.as_bytes())?;
            certificate = json!(id);
            staged = Some(dir);
            tls
        } else {
            let (cert, key) = certificate_paths(app, &certificate)
                .ok_or_else(|| error(400, "请先上传站点证书和私钥"))?;
            RustlsConfig::from_pem_file(cert, key)
                .await
                .map_err(invalid)?
        };
        let address = SocketAddr::from((if nginx { [127, 0, 0, 1] } else { [0, 0, 0, 0] }, port));
        if ssl
            .active
            .as_ref()
            .is_some_and(|listener| listener.address.port() == port && listener.address != address)
        {
            return Err(error(409, "切换 Nginx 模式时，请使用不同的 HTTPS 监听端口"));
        }
        let socket = match ssl.active.as_ref() {
            Some(listener) if listener.address == address => listener.socket.clone(),
            _ => SharedListener::bind_to(ListenerAddress(address))
                .await
                .map_err(|e| match e.kind() {
                    io::ErrorKind::AddrInUse => error(409, format!("端口 {port} 已被占用")),
                    io::ErrorKind::PermissionDenied => {
                        error(403, format!("系统拒绝监听端口 {port}"))
                    }
                    _ => e.into(),
                })?,
        };
        let server = Server::<ListenerAddress>::from_listener(socket.clone())
            .acceptor(RustlsAcceptor::new(tls));
        next = Some((address, socket, server));
    } else if input.get("files").is_some() {
        return Err(error(400, "请启用 SSL 后应用证书"));
    }
    if persist {
        let settings = json!({"enabled":enabled,"origin":origin,"port":port,
            "nginx":nginx,"redirect":redirect,"httpNetworks":raw_networks.trim(),"certificate":certificate});
        super::apply_remote(app, cfg["remoteAccess"].clone(), true, Some(settings)).await?;
    }
    if let Some(dir) = staged {
        let _ = dir.keep();
        if let Some((old, _)) = certificate_paths(app, &previous["certificate"])
            && let Some(dir) = old.parent()
        {
            let _ = fs::remove_file(dir.join("certificate.pem"));
            let _ = fs::remove_file(dir.join("key.pem"));
            let _ = fs::remove_dir(dir);
        }
    }
    let old = ssl.active.take();
    ssl.http_networks = http_networks;
    ssl.revision = revision;
    if let Some(old) = old {
        if next
            .as_ref()
            .is_some_and(|(address, _, _)| *address == old.address)
        {
            old.handle.graceful_shutdown(Some(Duration::from_secs(2)));
        } else {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(10)).await;
                old.handle.graceful_shutdown(Some(Duration::from_secs(2)));
            });
        }
    }
    if let Some((address, socket, server)) = next {
        let handle = Handle::new();
        let service = super::router(app, true, true, Some((revision, nginx)))
            .into_make_service_with_connect_info::<SocketAddr>();
        let task_handle = handle.clone();
        tokio::spawn(async move {
            if let Err(err) = server.handle(task_handle).serve(service).await {
                eprintln!("SSL listener: {err}");
            }
        });
        ssl.active = Some(Listener {
            address,
            socket,
            handle,
        });
    }
    ssl.failure = None;
    Ok(())
}

pub(super) async fn start(app: &App) {
    let value = app.config()["sslAccess"].clone();
    if value["enabled"] == true
        && let Err(err) = apply(app, &value, false).await
    {
        app.ssl.lock().await.failure = Some(err.1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_networks_match_only_the_configured_ranges() {
        let networks = parse_http_networks(" 192.168.1.0/24 \r\n\n10.1.2.3/32").unwrap();
        let allowed = |ip: &str| allows_http(&networks, ip.parse().unwrap());
        assert!(allowed("192.168.1.0"));
        assert!(allowed("192.168.1.255"));
        assert!(allowed("::ffff:192.168.1.8"));
        assert!(!allowed("192.168.2.0"));
        assert!(allowed("10.1.2.3"));
        assert!(!allowed("10.1.2.4"));
        assert!(!allowed("::1"));
        assert!(!allows_http(&[], "127.0.0.1".parse().unwrap()));
    }

    #[test]
    fn invalid_http_networks_report_the_original_line() {
        for invalid in ["192.168.1.1/24", "192.168.1.0/33", "10.0.0.1", "bad"] {
            let err = parse_http_networks(&format!("10.0.0.0/8\n\n{invalid}")).unwrap_err();
            assert!(err.1.contains("第 3 行"));
        }
    }
}
