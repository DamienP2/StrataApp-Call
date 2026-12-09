//! Le côté public de Call, seul dans la DMZ : un écouteur à part, en HTTPS seulement, qui ne sert
//! que la page de l'invité, sa signalisation et le relais TURN. Aucune route vers la régie, le
//! Core ou les flux : ceux-là sont sur l'écouteur interne (`STRATA_APP_BIND`).
//!
//! - HTTPS sur `https_port` (443) : certificat Let's Encrypt (TLS-ALPN-01, sur ce même port),
//!   fichiers donnés, ou auto-signé (essais). Le même port porte le TURN en TLS : après la
//!   poignée de main, un premier octet 0x00/0x01 (STUN) part au relais, le reste est du HTTP.
//! - TURN en UDP et en TCP sur `turn_port` (3478).
//! - Une limite de requêtes par adresse IP, des en-têtes de sécurité stricts (CSP, pas d'iframe,
//!   pas de cache des jetons, HSTS).
use axum::{
    body::Body,
    extract::{ConnectInfo, Request, State},
    http::{header, HeaderValue, StatusCode, Uri},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use futures_util::StreamExt;
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio_rustls::rustls;

use crate::{
    config::Settings,
    turn::{self, Policy, Proto},
    App,
};

/// L'adresse locale de l'interface publique : celle réglée, sinon celle de la route par défaut.
pub fn local_ip(s: &Settings) -> IpAddr {
    if let Ok(ip) = s.public_bind.parse::<IpAddr>() {
        if !ip.is_unspecified() {
            return ip;
        }
    }
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|u| u.connect("192.0.2.1:9").map(|_| u))
        .and_then(|u| u.local_addr())
        .map(|a| a.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
}

/// L'adresse d'écoute publique (toutes les interfaces si rien n'est réglé).
fn bind_ip(s: &Settings) -> IpAddr {
    s.public_bind
        .parse::<IpAddr>()
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
}

/// Le nom (ou l'adresse) que voient les invités.
pub fn host(s: &Settings) -> String {
    s.public_host().unwrap_or_else(|| local_ip(s).to_string())
}

/// L'adresse des liens.
pub fn base(s: &Settings) -> String {
    if !s.public_url.is_empty() {
        return s.public_url.clone();
    }
    let h = host(s);
    let h = if h.contains(':') { format!("[{h}]") } else { h };
    if s.https_port == 443 {
        format!("https://{h}")
    } else {
        format!("https://{h}:{}", s.https_port)
    }
}

pub fn policy(s: &Settings) -> Policy {
    Policy {
        local: local_ip(s),
        public: s.public_ip.parse().ok(),
        min: s.udp_min,
        max: s.udp_max,
    }
}

/// Le secret du relais (identifiants temporaires), gardé dans `turn.key` (0600).
pub fn secret(dir: &std::path::Path) -> Vec<u8> {
    let f = dir.join("turn.key");
    if let Ok(b) = std::fs::read(&f) {
        if b.len() >= 32 {
            return b;
        }
    }
    let mut b = vec![0u8; 32];
    getrandom::fill(&mut b).expect("random");
    let _ = std::fs::write(&f, &b);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600));
    }
    b
}

/// Ce qui oblige à rouvrir les écouteurs quand il change.
#[derive(Clone, PartialEq, Debug)]
struct Key {
    bind: IpAddr,
    https: u16,
    turn: Option<u16>,
    tls: String,
    host: String,
    cert: String,
    key: String,
    email: String,
    stamp: Option<std::time::SystemTime>,
}

fn key(s: &Settings) -> Key {
    let stamp = (s.tls_mode == "files")
        .then(|| {
            std::fs::metadata(&s.tls_cert)
                .and_then(|m| m.modified())
                .ok()
        })
        .flatten();
    Key {
        bind: bind_ip(s),
        https: s.https_port,
        turn: s.relay.then_some(s.turn_port),
        tls: s.tls_mode.clone(),
        host: host(s),
        cert: s.tls_cert.clone(),
        key: s.tls_key.clone(),
        email: s.acme_email.clone(),
        stamp,
    }
}

/// Le côté public : (ré)ouvert à chaque changement de ses réglages.
pub async fn supervise(app: Arc<App>) {
    let mut current: Option<(Key, Vec<tokio::task::JoinHandle<()>>)> = None;
    loop {
        let s = app.settings();
        app.turn.set_policy(policy(&s));
        let k = key(&s);
        if current.as_ref().map(|c| &c.0) != Some(&k) {
            if let Some((_, tasks)) = current.take() {
                for t in tasks {
                    t.abort();
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            let tasks = start(&app, &s, &k).await;
            current = Some((k, tasks));
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

fn status(app: &App, what: &str, err: Option<String>) {
    let mut st = app.public.lock().unwrap();
    st.retain(|(w, _)| w != what);
    if let Some(e) = &err {
        tracing::error!("ERROR public {what}: {e}");
    }
    st.push((what.to_string(), err));
}

async fn start(app: &Arc<App>, s: &Settings, k: &Key) -> Vec<tokio::task::JoinHandle<()>> {
    let mut tasks = Vec::new();
    app.public.lock().unwrap().clear();
    // Le relais : UDP et TCP.
    if let Some(p) = k.turn {
        match std::net::UdpSocket::bind((k.bind, p)) {
            Ok(u) => {
                status(app, "turn-udp", None);
                tasks.push(tokio::spawn(turn::serve_udp(app.turn.clone(), u)));
            }
            Err(e) => status(app, "turn-udp", Some(format!("{}:{p}: {e}", k.bind))),
        }
        match tokio::net::TcpListener::bind((k.bind, p)).await {
            Ok(l) => {
                status(app, "turn-tcp", None);
                let t = app.turn.clone();
                tasks.push(tokio::spawn(async move {
                    loop {
                        let Ok((c, from)) = l.accept().await else {
                            continue;
                        };
                        let _ = c.set_nodelay(true);
                        tokio::spawn(turn::serve_stream(
                            t.clone(),
                            Proto::Tcp,
                            from,
                            c,
                            Vec::new(),
                        ));
                    }
                }));
            }
            Err(e) => status(app, "turn-tcp", Some(format!("{}:{p}: {e}", k.bind))),
        }
    }
    // HTTPS (et TURN en TLS).
    let tls = match tls(app, s, k, &mut tasks).await {
        Ok(t) => t,
        Err(e) => {
            status(app, "https", Some(e));
            return tasks;
        }
    };
    let listener = match tokio::net::TcpListener::bind((k.bind, k.https)).await {
        Ok(l) => l,
        Err(e) => {
            status(app, "https", Some(format!("{}:{}: {e}", k.bind, k.https)));
            return tasks;
        }
    };
    status(app, "https", None);
    tracing::info!(
        "public side on https://{}:{} ({}), relay {:?}",
        k.bind,
        k.https,
        k.tls,
        k.turn
    );
    let router = router(app.clone());
    let app = app.clone();
    tasks.push(tokio::spawn(async move {
        loop {
            let Ok((c, from)) = listener.accept().await else {
                continue;
            };
            let (tls, router, app) = (tls.clone(), router.clone(), app.clone());
            tokio::spawn(async move {
                let _ = tokio::time::timeout(
                    Duration::from_secs(3600 * 12),
                    connection(app, tls, router, c, from),
                )
                .await;
            });
        }
    }));
    tasks
}

/// Les certificats.
#[derive(Clone)]
struct Tls {
    config: Arc<rustls::ServerConfig>,
    /// Let's Encrypt : la configuration du défi TLS-ALPN-01.
    challenge: Option<Arc<rustls::ServerConfig>>,
}

#[allow(deprecated)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn from_pem(cert: &[u8], key: &[u8]) -> Result<Arc<rustls::ServerConfig>, String> {
    use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(cert)
        .collect::<Result<_, _>>()
        .map_err(|e| format!("certificate: {e}"))?;
    if certs.is_empty() {
        return Err("certificate: none".into());
    }
    let key = PrivateKeyDer::from_pem_slice(key).map_err(|e| format!("key: {e}"))?;
    let c = rustls::ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| e.to_string())?;
    Ok(Arc::new(c))
}

/// Un certificat auto-signé pour ce nom, gardé dans `tls/` (stable d'un démarrage à l'autre).
fn self_signed(dir: &std::path::Path, host: &str) -> Result<Arc<rustls::ServerConfig>, String> {
    let d = dir.join("tls");
    let _ = std::fs::create_dir_all(&d);
    let (cf, kf) = (d.join(format!("{host}.crt")), d.join(format!("{host}.key")));
    if let (Ok(c), Ok(k)) = (std::fs::read(&cf), std::fs::read(&kf)) {
        if let Ok(x) = from_pem(&c, &k) {
            return Ok(x);
        }
    }
    let mut names = vec![host.to_string()];
    if host != "localhost" {
        names.push("localhost".into());
    }
    let ck = rcgen::generate_simple_self_signed(names).map_err(|e| e.to_string())?;
    let (c, k) = (ck.cert.pem(), ck.key_pair.serialize_pem());
    let _ = std::fs::write(&cf, &c);
    let _ = std::fs::write(&kf, &k);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&kf, std::fs::Permissions::from_mode(0o600));
    }
    from_pem(c.as_bytes(), k.as_bytes())
}

async fn tls(
    app: &Arc<App>,
    s: &Settings,
    k: &Key,
    tasks: &mut Vec<tokio::task::JoinHandle<()>>,
) -> Result<Tls, String> {
    let domain = s
        .public_host()
        .filter(|h| h.parse::<IpAddr>().is_err() && h.contains('.'));
    match (s.tls_mode.as_str(), domain) {
        ("files", _) => {
            let c = std::fs::read(&s.tls_cert).map_err(|e| format!("{}: {e}", s.tls_cert))?;
            let key = std::fs::read(&s.tls_key).map_err(|e| format!("{}: {e}", s.tls_key))?;
            Ok(Tls {
                config: from_pem(&c, &key)?,
                challenge: None,
            })
        }
        ("acme", Some(domain)) => {
            let cache = app.data_dir.join("acme");
            let mut cfg = rustls_acme::AcmeConfig::new([domain.clone()])
                .cache(rustls_acme::caches::DirCache::new(cache))
                .directory_lets_encrypt(true);
            if !s.acme_email.is_empty() {
                cfg = cfg.contact_push(format!("mailto:{}", s.acme_email));
            }
            let mut state = cfg.state();
            let challenge = state.challenge_rustls_config();
            let config = state.default_rustls_config();
            let a = app.clone();
            tasks.push(tokio::spawn(async move {
                while let Some(e) = state.next().await {
                    match e {
                        Ok(ok) => {
                            tracing::info!("certificate {domain}: {ok:?}");
                            status(&a, "certificate", None);
                        }
                        Err(err) => status(&a, "certificate", Some(format!("{domain}: {err}"))),
                    }
                }
            }));
            Ok(Tls {
                config,
                challenge: Some(challenge),
            })
        }
        (mode, _) => {
            if mode == "acme" {
                tracing::warn!(
                    "WARN no domain name for Let's Encrypt: self-signed certificate for {}",
                    k.host
                );
            }
            Ok(Tls {
                config: self_signed(&app.data_dir, &k.host)?,
                challenge: None,
            })
        }
    }
}

/// Ce qu'on a déjà lu, puis le reste du flux.
struct Prefixed<S> {
    head: Vec<u8>,
    pos: usize,
    inner: S,
}

impl<S: AsyncRead + Unpin> AsyncRead for Prefixed<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.pos < self.head.len() {
            let n = (self.head.len() - self.pos).min(buf.remaining());
            let p = self.pos;
            buf.put_slice(&self.head[p..p + n]);
            self.pos += n;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Prefixed<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Une connexion sur le port HTTPS : TLS, puis TURN ou HTTP selon le premier octet.
async fn connection(
    app: Arc<App>,
    tls: Tls,
    router: Router,
    c: tokio::net::TcpStream,
    from: SocketAddr,
) {
    let _ = c.set_nodelay(true);
    let start = tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), c);
    let Ok(Ok(hs)) = tokio::time::timeout(Duration::from_secs(10), start).await else {
        return;
    };
    let config = match &tls.challenge {
        Some(ch) if rustls_acme::is_tls_alpn_challenge(&hs.client_hello()) => ch.clone(),
        _ => tls.config.clone(),
    };
    let Ok(Ok(mut s)) = tokio::time::timeout(Duration::from_secs(10), hs.into_stream(config)).await
    else {
        return;
    };
    let mut head = vec![0u8; 4096];
    let n = match tokio::time::timeout(Duration::from_secs(15), s.read(&mut head)).await {
        Ok(Ok(n)) if n > 0 => n,
        _ => return,
    };
    head.truncate(n);
    if head[0] <= 0x01 {
        turn::serve_stream(app.turn.clone(), Proto::Tls, from, s, head).await;
        return;
    }
    let io = hyper_util::rt::TokioIo::new(Prefixed {
        head,
        pos: 0,
        inner: s,
    });
    let svc = hyper::service::service_fn(move |mut req: hyper::Request<hyper::body::Incoming>| {
        req.extensions_mut().insert(ConnectInfo(from));
        let r = router.clone();
        async move {
            use tower::ServiceExt;
            r.oneshot(req.map(Body::new)).await
        }
    });
    let _ = hyper::server::conn::http1::Builder::new()
        .timer(hyper_util::rt::TokioTimer::new())
        .header_read_timeout(Duration::from_secs(15))
        .serve_connection(io, svc)
        .with_upgrades()
        .await;
}

/// Les routes publiques : la page de l'invité et sa signalisation. Rien d'autre.
pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/j/api/ws", get(crate::signal::guest_ws))
        .route("/j/{*rest}", get(guest_page))
        .fallback(|| async { (StatusCode::NOT_FOUND, "not found") })
        .layer(middleware::from_fn_with_state(app.clone(), protect))
        .with_state(app)
}

/// Une limite par adresse IP, puis les en-têtes de sécurité.
async fn protect(State(app): State<Arc<App>>, req: Request, next: Next) -> Response {
    let ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .filter(|h| {
            h.chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c))
        })
        .unwrap_or_default()
        .to_string();
    let mut r = if !app.guard.allow(ip) {
        if req.uri().path() == "/j/api/ws" {
            app.guard.record(ip, "", "", "limited");
        }
        (StatusCode::TOO_MANY_REQUESTS, "too many requests").into_response()
    } else {
        next.run(req).await
    };
    let h = r.headers_mut();
    let csp = format!(
        "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' blob:; font-src 'self'; connect-src 'self' wss://{host}; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    );
    let set = |h: &mut axum::http::HeaderMap, k: &'static str, v: &str| {
        if let Ok(v) = HeaderValue::from_str(v) {
            h.insert(k, v);
        }
    };
    set(h, "content-security-policy", &csp);
    set(h, "x-frame-options", "DENY");
    set(h, "x-content-type-options", "nosniff");
    set(h, "referrer-policy", "no-referrer");
    set(h, "strict-transport-security", "max-age=31536000");
    set(h, "cross-origin-opener-policy", "same-origin");
    set(h, "cross-origin-resource-policy", "same-origin");
    set(
        h,
        "permissions-policy",
        "camera=(self), microphone=(self), geolocation=(), payment=(), usb=()",
    );
    set(h, "x-robots-tag", "noindex, nofollow");
    if !h
        .get(header::CACHE_CONTROL)
        .is_some_and(|v| v.as_bytes().starts_with(b"public"))
    {
        set(h, "cache-control", "no-store");
    }
    r
}

/// La page de l'invité et ses fichiers, sous `/j/`.
async fn guest_page(State(app): State<Arc<App>>, uri: Uri) -> Response {
    let rest = uri.path().trim_start_matches("/j/");
    // En démo, l'image du retour (pas de flux du Core).
    if rest == "demo.svg" {
        if let Some(d) = &app.demo {
            return (
                [(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("image/svg+xml"),
                )],
                d.studio(),
            )
                .into_response();
        }
    }
    if let Some(a) = rest.strip_prefix("assets/") {
        if !a.contains("..") {
            return crate::file(&format!("assets/{a}"));
        }
    }
    if !rest.contains('/') && rest.contains('.') {
        return crate::file(rest);
    }
    let mut r = crate::file("guest.html");
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

/// Où sont les fichiers de l'état du côté public (pour la régie et les réglages).
pub fn describe(app: &App) -> Vec<(String, Option<String>)> {
    app.public.lock().unwrap().clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let mut s = Settings {
            public_bind: "10.0.0.5".into(),
            https_port: 8443,
            ..Settings::default()
        };
        assert_eq!(local_ip(&s), "10.0.0.5".parse::<IpAddr>().unwrap());
        assert_eq!(base(&s), "https://10.0.0.5:8443");
        s.public_ip = "203.0.113.7".into();
        assert_eq!(base(&s), "https://203.0.113.7:8443");
        s.public_url = "https://call.exemple.fr".into();
        assert_eq!(base(&s), "https://call.exemple.fr");
        let p = policy(&s);
        assert_eq!(p.public, Some("203.0.113.7".parse().unwrap()));
        assert!(self_signed(
            &std::env::temp_dir().join(format!("call-tls-{}", std::process::id())),
            "localhost"
        )
        .is_ok());
    }
}
