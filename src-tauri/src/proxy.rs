//! Local `*.localhost` reverse proxy.
//!
//! 443: terminate TLS (per-SNI leaf certs from the local CA), then copy raw
//! bytes to `127.0.0.1:<port>` — no HTTP parsing, so WebSocket/HMR/streaming
//! just work. 80: answer every request with a 301 to the https address.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

use crate::ca::{self, is_localhost_name, LeafResolver, LocalCa};

pub const HTTPS_PORT: u16 = 443;
pub const HTTP_PORT: u16 = 80;
const MAX_HEAD_BYTES: usize = 8 * 1024;
const HEAD_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Deserialize)]
pub struct Route {
    pub hostname: String,
    pub port: u16,
}

/// Full host name (`<label>.localhost`) → target port.
pub type RouteTable = Arc<RwLock<HashMap<String, u16>>>;

#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
pub struct ProxyStatus {
    pub running: bool,
    /// true when 443 is served (named links are https); false in HTTP-only
    /// mode, where port 80 forwards plain HTTP.
    pub https: bool,
    pub trusted: bool,
    pub error: Option<String>,
}

fn is_valid_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !label.starts_with('-')
        && !label.ends_with('-')
}

/// Replace the whole route table (no diffing). Invalid labels are dropped.
pub fn replace_routes(table: &RouteTable, routes: &[Route]) {
    let map: HashMap<String, u16> = routes
        .iter()
        .filter(|r| is_valid_label(&r.hostname))
        .map(|r| (format!("{}.localhost", r.hostname), r.port))
        .collect();
    *table.write().unwrap() = map;
}

pub fn lookup(table: &RouteTable, host: &str) -> Option<u16> {
    table.read().unwrap().get(host).copied()
}

/// The proxy may be bound to a wildcard address, so every connection must be
/// checked: only loopback sources are served.
pub fn is_allowed_peer(addr: &SocketAddr) -> bool {
    addr.ip().is_loopback()
}

/// Build the 301 `Location` for a plain-HTTP request head, or None when the
/// request is malformed or not addressed to a `.localhost` host.
pub fn redirect_location(head: &[u8]) -> Option<String> {
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut req = httparse::Request::new(&mut headers);
    req.parse(head).ok()?;
    let path = req.path?;
    if !path.starts_with('/') {
        return None;
    }
    let host_header = req
        .headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("host"))?;
    let host = std::str::from_utf8(host_header.value).ok()?;
    let host = host.split(':').next()?.to_ascii_lowercase();
    if !is_localhost_name(&host) {
        return None;
    }
    Some(format!("https://{host}{path}"))
}

async fn write_status(stream: &mut (impl AsyncWriteExt + Unpin), status: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// Try IPv4 loopback first, then IPv6 — dev servers bind either one.
async fn connect_upstream(port: u16) -> std::io::Result<TcpStream> {
    match TcpStream::connect(("127.0.0.1", port)).await {
        Ok(s) => Ok(s),
        Err(_) => TcpStream::connect(("::1", port)).await,
    }
}

async fn handle_https(
    stream: TcpStream,
    acceptor: TlsAcceptor,
    routes: RouteTable,
) -> std::io::Result<()> {
    let mut tls = acceptor.accept(stream).await?;
    let host = tls
        .get_ref()
        .1
        .server_name()
        .map(|s| s.to_ascii_lowercase());
    let port = host.as_deref().and_then(|h| lookup(&routes, h));
    let Some(port) = port else {
        let name = host.unwrap_or_default();
        write_status(&mut tls, "404 Not Found", &format!("No Port Bar route for {name}\n")).await;
        return Ok(());
    };
    let mut upstream = match connect_upstream(port).await {
        Ok(u) => u,
        Err(_) => {
            write_status(
                &mut tls,
                "502 Bad Gateway",
                &format!("Nothing is listening on port {port}\n"),
            )
            .await;
            return Ok(());
        }
    };
    tokio::io::copy_bidirectional(&mut tls, &mut upstream).await?;
    Ok(())
}

/// What the port-80 listener does with a request.
#[derive(Clone)]
pub enum HttpMode {
    /// 443 is served: answer with a 301 to the https address.
    Redirect,
    /// 443 is unavailable: forward by Host header over plain HTTP.
    Forward(RouteTable),
}

/// Host header value (lowercased, port stripped) of a request head.
pub fn request_host(head: &[u8]) -> Option<String> {
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut req = httparse::Request::new(&mut headers);
    req.parse(head).ok()?;
    let host_header = req
        .headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("host"))?;
    let host = std::str::from_utf8(host_header.value).ok()?;
    let host = host.split(':').next()?.to_ascii_lowercase();
    is_localhost_name(&host).then_some(host)
}

async fn handle_http(mut stream: TcpStream, mode: HttpMode) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let read_head = async {
        loop {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                return Ok::<bool, std::io::Error>(false);
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                return Ok(true);
            }
            if buf.len() > MAX_HEAD_BYTES {
                return Ok(false);
            }
        }
    };
    let complete = tokio::time::timeout(HEAD_TIMEOUT, read_head)
        .await
        .unwrap_or(Ok(false))?;
    if !complete {
        write_status(&mut stream, "400 Bad Request", "Bad request\n").await;
        return Ok(());
    }
    if let HttpMode::Forward(routes) = &mode {
        let Some(host) = request_host(&buf) else {
            write_status(&mut stream, "400 Bad Request", "Bad request\n").await;
            return Ok(());
        };
        let Some(port) = lookup(routes, &host) else {
            write_status(&mut stream, "404 Not Found", &format!("No Port Bar route for {host}\n")).await;
            return Ok(());
        };
        let Ok(mut upstream) = connect_upstream(port).await else {
            write_status(&mut stream, "502 Bad Gateway", &format!("Nothing is listening on port {port}\n")).await;
            return Ok(());
        };
        upstream.write_all(&buf).await?; // replay the head we already consumed
        tokio::io::copy_bidirectional(&mut stream, &mut upstream).await?;
        return Ok(());
    }
    match redirect_location(&buf) {
        Some(location) => {
            let resp = format!(
                "HTTP/1.1 301 Moved Permanently\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
        None => write_status(&mut stream, "400 Bad Request", "Bad request\n").await,
    }
    Ok(())
}

pub async fn serve_https(listener: TcpListener, acceptor: TlsAcceptor, routes: RouteTable) {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        if !is_allowed_peer(&peer) {
            continue; // dropped → connection closed without any data
        }
        let acceptor = acceptor.clone();
        let routes = routes.clone();
        tokio::spawn(async move {
            let _ = handle_https(stream, acceptor, routes).await;
        });
    }
}

pub async fn serve_http(listener: TcpListener, mode: HttpMode) {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        if !is_allowed_peer(&peer) {
            continue;
        }
        let mode = mode.clone();
        tokio::spawn(async move {
            let _ = handle_http(stream, mode).await;
        });
    }
}

/// Prefer loopback; fall back to the wildcard address (privileged ports on
/// macOS are only unprivileged for the wildcard bind). Non-loopback clients
/// are rejected at accept time either way.
async fn bind(port: u16) -> Result<TcpListener, String> {
    if let Ok(l) = TcpListener::bind(("127.0.0.1", port)).await {
        return Ok(l);
    }
    TcpListener::bind(("0.0.0.0", port))
        .await
        .map_err(|e| format!("Cannot listen on port {port}: {e}"))
}

pub fn tls_acceptor(ca: Arc<LocalCa>) -> Result<TlsAcceptor, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(LeafResolver::new(ca)));
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(config)))
}

struct Inner {
    running: bool,
    https: bool,
    trusted: bool,
    error: Option<String>,
    ca: Option<Arc<LocalCa>>,
    tasks: Vec<JoinHandle<()>>,
}

pub struct ProxyManager {
    routes: RouteTable,
    inner: tokio::sync::Mutex<Inner>,
}

impl ProxyManager {
    pub fn new() -> Self {
        Self {
            routes: Arc::new(RwLock::new(HashMap::new())),
            inner: tokio::sync::Mutex::new(Inner {
                running: false,
                https: false,
                trusted: false,
                error: None,
                ca: None,
                tasks: Vec::new(),
            }),
        }
    }

    pub fn routes(&self) -> RouteTable {
        self.routes.clone()
    }

    /// Start listening if not already running. Failure is recorded in the
    /// status instead of being returned, so callers can fall back gracefully.
    pub async fn ensure_started(&self, data_dir: &Path) -> ProxyStatus {
        let mut inner = self.inner.lock().await;
        if !inner.running {
            match self.start(data_dir).await {
                Ok((ca, tasks, https)) => {
                    let cert_path = ca.cert_path().to_path_buf();
                    inner.trusted = tokio::task::spawn_blocking(move || ca::is_trusted(&cert_path))
                        .await
                        .unwrap_or(false);
                    inner.ca = Some(ca);
                    inner.tasks = tasks;
                    inner.running = true;
                    inner.https = https;
                    inner.error = None;
                }
                Err(e) => {
                    inner.running = false;
                    inner.https = false;
                    inner.error = Some(e);
                }
            }
        }
        Self::snapshot(&inner)
    }

    /// 443 up → https mode (80 redirects when available).
    /// Only 80 up → HTTP-only mode (80 forwards by Host).
    /// Neither → error, callers fall back to `http://localhost:<port>`.
    async fn start(
        &self,
        data_dir: &Path,
    ) -> Result<(Arc<LocalCa>, Vec<JoinHandle<()>>, bool), String> {
        let ca = Arc::new(LocalCa::load_or_create(data_dir)?);
        let acceptor = tls_acceptor(ca.clone())?;
        let https = bind(HTTPS_PORT).await;
        let http = bind(HTTP_PORT).await;
        match (https, http) {
            (Ok(https), http) => {
                let mut tasks = vec![tokio::spawn(serve_https(https, acceptor, self.routes.clone()))];
                if let Ok(http) = http {
                    tasks.push(tokio::spawn(serve_http(http, HttpMode::Redirect)));
                }
                Ok((ca, tasks, true))
            }
            (Err(_), Ok(http)) => {
                let tasks = vec![tokio::spawn(serve_http(http, HttpMode::Forward(self.routes.clone())))];
                Ok((ca, tasks, false))
            }
            (Err(e443), Err(e80)) => Err(format!("{e443}; {e80}")),
        }
    }

    fn snapshot(inner: &Inner) -> ProxyStatus {
        ProxyStatus {
            running: inner.running,
            https: inner.https,
            trusted: inner.trusted,
            error: inner.error.clone(),
        }
    }

    /// Re-check CA trust with the system and return the current status.
    pub async fn status(&self) -> ProxyStatus {
        let mut inner = self.inner.lock().await;
        if let Some(ca) = inner.ca.clone() {
            let cert_path = ca.cert_path().to_path_buf();
            inner.trusted = tokio::task::spawn_blocking(move || ca::is_trusted(&cert_path))
                .await
                .unwrap_or(false);
        }
        Self::snapshot(&inner)
    }

    /// Ask macOS to trust the CA (shows its own authorization dialog).
    pub async fn trust_ca(&self) -> Result<ProxyStatus, String> {
        let ca = self
            .inner
            .lock()
            .await
            .ca
            .clone()
            .ok_or("Proxy is not running")?;
        let cert_path = ca.cert_path().to_path_buf();
        tokio::task::spawn_blocking(move || ca::trust(&cert_path))
            .await
            .map_err(|e| e.to_string())??;
        Ok(self.status().await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::{CertificateDer, ServerName};
    use std::path::PathBuf;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::TlsConnector;

    fn route(h: &str, p: u16) -> Route {
        Route { hostname: h.to_string(), port: p }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("portbar-proxy-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_replace_routes_replaces_whole_table() {
        let table: RouteTable = Arc::new(RwLock::new(HashMap::new()));
        replace_routes(&table, &[route("ainative", 3000), route("api", 4000)]);
        assert_eq!(lookup(&table, "ainative.localhost"), Some(3000));
        assert_eq!(lookup(&table, "api.localhost"), Some(4000));
        replace_routes(&table, &[route("api", 4001)]);
        assert_eq!(lookup(&table, "ainative.localhost"), None, "old route removed");
        assert_eq!(lookup(&table, "api.localhost"), Some(4001));
    }

    #[test]
    fn test_replace_routes_drops_invalid_labels() {
        let table: RouteTable = Arc::new(RwLock::new(HashMap::new()));
        replace_routes(&table, &[route("Bad Name", 1), route("", 2), route("-x", 3), route("ok", 4)]);
        assert_eq!(table.read().unwrap().len(), 1);
        assert_eq!(lookup(&table, "ok.localhost"), Some(4));
    }

    #[test]
    fn test_is_allowed_peer_only_loopback() {
        assert!(is_allowed_peer(&"127.0.0.1:5000".parse().unwrap()));
        assert!(is_allowed_peer(&"[::1]:5000".parse().unwrap()));
        assert!(!is_allowed_peer(&"192.168.1.20:5000".parse().unwrap()));
        assert!(!is_allowed_peer(&"8.8.8.8:5000".parse().unwrap()));
    }

    #[test]
    fn test_redirect_location_keeps_path_and_query() {
        let head = b"GET /app?x=1 HTTP/1.1\r\nHost: ainative.localhost\r\n\r\n";
        assert_eq!(
            redirect_location(head).as_deref(),
            Some("https://ainative.localhost/app?x=1")
        );
    }

    #[test]
    fn test_redirect_location_strips_port_and_rejects_foreign_hosts() {
        let head = b"GET / HTTP/1.1\r\nHost: AiNative.localhost:80\r\n\r\n";
        assert_eq!(redirect_location(head).as_deref(), Some("https://ainative.localhost/"));
        assert_eq!(redirect_location(b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n"), None);
        assert_eq!(redirect_location(b"GET / HTTP/1.1\r\n\r\n"), None);
        assert_eq!(redirect_location(b"garbage"), None);
    }

    /// Start the HTTPS proxy on a random port and return (addr, ca, routes).
    async fn start_https(tag: &str) -> (SocketAddr, Arc<LocalCa>, RouteTable) {
        let ca = Arc::new(LocalCa::load_or_create(&temp_dir(tag)).unwrap());
        let acceptor = tls_acceptor(ca.clone()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let routes: RouteTable = Arc::new(RwLock::new(HashMap::new()));
        tokio::spawn(serve_https(listener, acceptor, routes.clone()));
        (addr, ca, routes)
    }

    fn connector(ca: &LocalCa) -> TlsConnector {
        let b64: String = ca.cert_pem().lines().filter(|l| !l.starts_with("-----")).collect();
        let der = CertificateDer::from(decode_b64(&b64));
        let mut roots = rustls::RootCertStore::empty();
        roots.add(der).unwrap();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        TlsConnector::from(Arc::new(config))
    }

    fn decode_b64(s: &str) -> Vec<u8> {
        let val = |c: u8| match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => 255,
        };
        let (mut out, mut buf, mut bits) = (Vec::new(), 0u32, 0);
        for c in s.bytes().filter(|c| *c != b'=') {
            buf = (buf << 6) | val(c) as u32;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((buf >> bits) as u8);
                buf &= (1 << bits) - 1;
            }
        }
        out
    }

    async fn echo_server() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    while let Ok(n) = s.read(&mut buf).await {
                        if n == 0 || s.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        port
    }

    #[tokio::test]
    async fn test_https_forwards_bytes_round_trip() {
        let (addr, ca, routes) = start_https("fwd").await;
        let echo = echo_server().await;
        replace_routes(&routes, &[route("ainative", echo)]);

        let tcp = TcpStream::connect(addr).await.unwrap();
        let name = ServerName::try_from("ainative.localhost".to_string()).unwrap();
        let mut tls = connector(&ca).connect(name, tcp).await.unwrap();
        tls.write_all(b"hello through proxy").await.unwrap();
        let mut got = vec![0u8; 19];
        tls.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"hello through proxy");
    }

    #[tokio::test]
    async fn test_https_websocket_upgrade_bytes_pass_through() {
        // The proxy never parses HTTP, so an Upgrade handshake and subsequent
        // frames are plain bytes. Emulate a server that answers the upgrade.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let n = s.read(&mut buf).await.unwrap();
            assert!(std::str::from_utf8(&buf[..n]).unwrap().contains("Upgrade: websocket"));
            s.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
                .await
                .unwrap();
            let n = s.read(&mut buf).await.unwrap();
            s.write_all(&buf[..n]).await.unwrap(); // echo a frame
        });
        let (addr, ca, routes) = start_https("ws").await;
        replace_routes(&routes, &[route("ainative", ws_port)]);

        let tcp = TcpStream::connect(addr).await.unwrap();
        let name = ServerName::try_from("ainative.localhost".to_string()).unwrap();
        let mut tls = connector(&ca).connect(name, tcp).await.unwrap();
        tls.write_all(b"GET /ws HTTP/1.1\r\nHost: ainative.localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
            .await
            .unwrap();
        let mut head = [0u8; 256];
        let n = tls.read(&mut head).await.unwrap();
        assert!(std::str::from_utf8(&head[..n]).unwrap().starts_with("HTTP/1.1 101"));
        tls.write_all(b"frame-1").await.unwrap();
        let mut frame = [0u8; 7];
        tls.read_exact(&mut frame).await.unwrap();
        assert_eq!(&frame, b"frame-1");
    }

    #[tokio::test]
    async fn test_https_unknown_host_gets_404() {
        let (addr, ca, _routes) = start_https("404").await;
        let tcp = TcpStream::connect(addr).await.unwrap();
        let name = ServerName::try_from("unknown.localhost".to_string()).unwrap();
        let mut tls = connector(&ca).connect(name, tcp).await.unwrap();
        let mut resp = String::new();
        tls.read_to_string(&mut resp).await.ok();
        assert!(resp.starts_with("HTTP/1.1 404"), "got: {resp}");
    }

    #[tokio::test]
    async fn test_https_non_localhost_sni_fails_handshake() {
        let (addr, ca, _routes) = start_https("sni").await;
        let tcp = TcpStream::connect(addr).await.unwrap();
        let name = ServerName::try_from("example.com".to_string()).unwrap();
        assert!(connector(&ca).connect(name, tcp).await.is_err());
    }

    #[tokio::test]
    async fn test_https_dead_upstream_gets_502() {
        let (addr, ca, routes) = start_https("502").await;
        let dead = {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            l.local_addr().unwrap().port()
        };
        replace_routes(&routes, &[route("ainative", dead)]);
        let tcp = TcpStream::connect(addr).await.unwrap();
        let name = ServerName::try_from("ainative.localhost".to_string()).unwrap();
        let mut tls = connector(&ca).connect(name, tcp).await.unwrap();
        let mut resp = String::new();
        tls.read_to_string(&mut resp).await.ok();
        assert!(resp.starts_with("HTTP/1.1 502"), "got: {resp}");
    }

    #[tokio::test]
    async fn test_http_redirects_to_https_with_path() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve_http(listener, HttpMode::Redirect));
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET /app?x=1 HTTP/1.1\r\nHost: ainative.localhost\r\n\r\n").await.unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 301"), "got: {resp}");
        assert!(resp.contains("Location: https://ainative.localhost/app?x=1\r\n"), "got: {resp}");
    }

    #[tokio::test]
    async fn test_http_foreign_host_is_not_redirected() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve_http(listener, HttpMode::Redirect));
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET / HTTP/1.1\r\nHost: evil.example\r\n\r\n").await.unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 400"), "got: {resp}");
        assert!(!resp.contains("Location"));
    }

    #[tokio::test]
    async fn test_http_forward_mode_relays_request_and_response() {
        // upstream: replies with the first request line it receives
        let up = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = up.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = up.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let n = s.read(&mut buf).await.unwrap();
            let first = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap().to_string();
            let body = format!("upstream saw: {first}");
            s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes())
                .await
                .unwrap();
        });
        let routes: RouteTable = Arc::new(RwLock::new(HashMap::new()));
        replace_routes(&routes, &[route("ainative", up_port)]);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve_http(listener, HttpMode::Forward(routes)));

        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET /app?x=1 HTTP/1.1\r\nHost: ainative.localhost\r\n\r\n").await.unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 200"), "got: {resp}");
        assert!(resp.ends_with("upstream saw: GET /app?x=1 HTTP/1.1"), "got: {resp}");
    }

    #[tokio::test]
    async fn test_http_forward_mode_unknown_host_404_and_foreign_host_400() {
        let routes: RouteTable = Arc::new(RwLock::new(HashMap::new()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve_http(listener, HttpMode::Forward(routes)));

        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET / HTTP/1.1\r\nHost: nope.localhost\r\n\r\n").await.unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 404"), "got: {resp}");

        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n").await.unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 400"), "got: {resp}");
    }

    #[tokio::test]
    async fn test_http_forward_mode_dead_upstream_502() {
        let dead = {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            l.local_addr().unwrap().port()
        };
        let routes: RouteTable = Arc::new(RwLock::new(HashMap::new()));
        replace_routes(&routes, &[route("ainative", dead)]);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve_http(listener, HttpMode::Forward(routes)));
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET / HTTP/1.1\r\nHost: ainative.localhost\r\n\r\n").await.unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 502"), "got: {resp}");
    }
}
