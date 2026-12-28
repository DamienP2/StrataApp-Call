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
    http::{header, HeaderMap, HeaderValue, StatusCode, Uri},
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
        hidden: false,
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
    fallback: u16,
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
        fallback: s.https_fallback,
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
                *app.public_https.lock().unwrap() = None;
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
    // Le port HTTPS, sinon le port de repli : sans écouteur, Call continue (liens par le Core).
    let (listener, port) = match tokio::net::TcpListener::bind((k.bind, k.https)).await {
        Ok(l) => {
            status(app, "https", None);
            (l, k.https)
        }
        Err(e) => {
            status(app, "https", Some(format!("{}:{}: {e}", k.bind, k.https)));
            let fb = (k.fallback != 0 && k.fallback != k.https).then_some(k.fallback);
            let Some(fb) = fb else {
                return tasks;
            };
            match tokio::net::TcpListener::bind((k.bind, fb)).await {
                Ok(l) => {
                    status(app, "fallback", None);
                    (l, fb)
                }
                Err(e) => {
                    status(app, "fallback", Some(format!("{}:{fb}: {e}", k.bind)));
                    return tasks;
                }
            }
        }
    };
    *app.public_https.lock().unwrap() = Some((port, tls.trusted));
    tracing::info!(
        "public side on https://{}:{port} ({}), relay {:?}",
        k.bind,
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
    /// Reconnu par les navigateurs (fichiers ou Let's Encrypt), pas auto-signé.
    trusted: bool,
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
                trusted: true,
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
                trusted: true,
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
                trusted: false,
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

/// Les routes de l'invité, sous `/j/` seulement : la page, ses fichiers et sa signalisation.
/// Servies sur l'écouteur public et sur l'écouteur interne (relais du Core, `[relay] public`).
pub fn guest_routes(app: Arc<App>) -> Router<Arc<App>> {
    routes().route_layer(middleware::from_fn_with_state(app, protect))
}

fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/j/api/ws", get(crate::signal::guest_ws))
        .route("/j/{*rest}", get(guest_page))
}

/// Les routes publiques : celles de l'invité. Rien d'autre.
pub fn router(app: Arc<App>) -> Router {
    routes()
        .fallback(|| async { (StatusCode::NOT_FOUND, "not found") })
        .layer(middleware::from_fn_with_state(app.clone(), protect))
        .with_state(app)
}

/// L'adresse du client : celle de la connexion, ou, quand la requête vient du Core sur cette
/// machine, la dernière adresse non locale de `X-Forwarded-For` (la chaîne qu'il a écrite).
pub fn client_ip(headers: &HeaderMap, peer: IpAddr) -> IpAddr {
    if !plain(peer).is_loopback() {
        return plain(peer);
    }
    let chain: Vec<IpAddr> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|x| x.trim().parse::<IpAddr>().ok())
        .map(plain)
        .collect();
    chain
        .iter()
        .rev()
        .find(|ip| !ip.is_loopback())
        .or(chain.last())
        .copied()
        .unwrap_or(plain(peer))
}

fn plain(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

fn clean_host(h: &str) -> Option<&str> {
    (!h.is_empty()
        && h.len() <= 253
        && h.chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c)))
    .then_some(h)
}

/// Le nom et le schéma vus par le navigateur : ceux transmis par le Core quand il relaie,
/// sinon ceux de la connexion (l'écouteur public est en HTTPS).
fn seen(headers: &HeaderMap, peer: IpAddr) -> (String, bool) {
    let get = |k: &str| headers.get(k).and_then(|v| v.to_str().ok());
    if plain(peer).is_loopback() {
        if let Some(h) = get("x-forwarded-host").and_then(clean_host) {
            let https = get("x-forwarded-proto").is_some_and(|p| {
                p.split(',')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("https")
            });
            return (h.to_string(), https);
        }
    }
    let h = get(header::HOST.as_str())
        .and_then(clean_host)
        .unwrap_or_default();
    (h.to_string(), !plain(peer).is_loopback())
}

/// Le fichier où l'adresse du relais du Core est gardée.
pub const RELAY_FILE: &str = "relay-base.txt";

/// Une adresse de lien sûre : `http(s)://nom[:port]`, sans chemin.
pub fn valid_base(b: &str) -> bool {
    let rest = b
        .strip_prefix("https://")
        .or_else(|| b.strip_prefix("http://"));
    rest.is_some_and(|h| clean_host(h).is_some())
}

/// Apprend l'adresse par laquelle le Core relaie Call, d'une requête de la régie qu'il a relayée.
pub fn learn_relay(app: &App, headers: &HeaderMap, peer: IpAddr) {
    if !plain(peer).is_loopback() || headers.get("x-strata-cockpit").is_none() {
        return;
    }
    let Some(h) = headers
        .get("x-forwarded-host")
        .and_then(|v| v.to_str().ok())
        .and_then(clean_host)
    else {
        return;
    };
    // Le port interne de Call n'est pas une adresse pour les invités.
    let port = h.rsplit_once(':').and_then(|(_, p)| p.parse::<u16>().ok());
    if port.is_some_and(|p| Some(p) == crate::internal_port()) {
        return;
    }
    let (_, https) = seen(headers, peer);
    let b = format!("{}://{h}", if https { "https" } else { "http" });
    let mut cur = app.relay_base.lock().unwrap();
    // Un nom (sous-domaine) vaut mieux qu'une adresse IP : on ne le remplace pas par une IP.
    let named = |x: &str| {
        let host = x.split("://").nth(1).unwrap_or("");
        let host = host.rsplit_once(':').map_or(host, |(a, _)| a);
        host.trim_matches(['[', ']']).parse::<IpAddr>().is_err()
    };
    let better = match cur.as_deref() {
        None => true,
        Some(c) if c == b => false,
        Some(c) => named(&b) || !named(c) || (https && c.starts_with("http://")),
    };
    if better {
        tracing::info!("guest links through the Core: {b}");
        let _ = std::fs::write(app.data_dir.join(RELAY_FILE), &b);
        *cur = Some(b);
    }
}

/// Par où passent les liens des invités.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Via {
    /// Strata Gate, le relais en DMZ (réglé dans le Core).
    Gate,
    /// L'adresse réglée (`public_url`).
    Url,
    /// L'écouteur public de Call.
    Public,
    /// Le relais du Core (sous-domaine ou port + 10000).
    Core,
    /// Rien qui marche à coup sûr : l'adresse calculée.
    Guess,
}

/// L'adresse des liens, et par où elle passe. Jamais un port où le Core demande une connexion :
/// l'écouteur public s'il tourne, sinon le relais du Core (chemins `/j/` publics).
pub fn choose(s: &Settings, https: Option<(u16, bool)>, relay: Option<&str>) -> (String, Via) {
    if !s.public_url.is_empty() {
        return (s.public_url.clone(), Via::Url);
    }
    let own = |port: u16| {
        let h = host(s);
        let h = if h.contains(':') { format!("[{h}]") } else { h };
        if port == 443 {
            format!("https://{h}")
        } else {
            format!("https://{h}:{port}")
        }
    };
    let core_https = relay.filter(|r| r.starts_with("https://"));
    match (https, core_https, relay) {
        (Some((p, true)), _, _) => (own(p), Via::Public),
        (_, Some(r), _) => (r.to_string(), Via::Core),
        (Some((p, false)), _, _) => (own(p), Via::Public),
        (None, None, Some(r)) => (r.to_string(), Via::Core),
        (None, None, None) => (base(s), Via::Guess),
    }
}

pub fn guest_base(app: &App) -> (String, Via) {
    if let Some(w) = app.gate.way() {
        return (w.url, Via::Gate);
    }
    let https = *app.public_https.lock().unwrap();
    let relay = app.relay_base.lock().unwrap().clone();
    choose(&app.settings(), https, relay.as_deref())
}

/// Un nom qui ne mène qu'à cette machine (`localhost`, 127.0.0.1, ::1).
fn local_only(base: &str) -> bool {
    let rest = base.split("://").nth(1).unwrap_or(base);
    let host = clean_host(rest).unwrap_or(rest);
    let host = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.rsplit_once(':').map_or(host, |(h, _)| h),
    };
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|ip| plain(ip).is_loopback())
}

/// Ce que la régie montre de l'accès des invités : rien quand il marche par le chemin prévu, une
/// info discrète quand il passe ailleurs mais marche (par le Core, port de repli), un
/// avertissement seulement s'il y a un vrai problème (aucun accès, certificat refusé par les
/// navigateurs, pas de HTTPS alors que l'invité n'est pas sur cette machine : la caméra l'exige).
pub fn notice(
    s: &Settings,
    https: Option<(u16, bool)>,
    base: &str,
    via: Via,
) -> (Option<String>, Option<String>) {
    let p = s.https_port;
    match via {
        Via::Url | Via::Gate => (None, None),
        Via::Public => match https {
            Some((_, false)) => (Some("Accès invités : certificat auto-signé".into()), None),
            Some((q, true)) if q != p => (None, Some(format!("Invités par le port {q}"))),
            _ => (None, None),
        },
        Via::Core if base.starts_with("https://") => (None, Some("Invités par le Core".into())),
        Via::Core if local_only(base) => (
            None,
            Some("Invités par le Core, sur cette machine seulement".into()),
        ),
        Via::Core => (
            Some("Accès invités sans HTTPS : caméra refusée hors de cette machine".into()),
            None,
        ),
        Via::Guess => (
            Some(format!("Aucun accès invités : port {p} indisponible")),
            None,
        ),
    }
}

/// L'accès des invités, pour la régie : l'adresse des liens, un avertissement ou une info.
pub fn access(app: &App) -> serde_json::Value {
    let s = app.settings();
    let https = *app.public_https.lock().unwrap();
    let (base, via) = guest_base(app);
    let (warning, info) = match app.gate.way() {
        Some(w) if !w.connected => (Some("Accès invités : Gate n'est pas relié".into()), None),
        _ => notice(&s, https, &base, via),
    };
    serde_json::json!({
        "base": base,
        "via": match via { Via::Gate => "gate", Via::Url => "url", Via::Public => "public", Via::Core => "core", Via::Guess => "guess" },
        "port": https.map(|h| h.0),
        "warning": warning,
        "info": info,
    })
}

/// Une limite par adresse IP, puis les en-têtes de sécurité.
async fn protect(State(app): State<Arc<App>>, req: Request, next: Next) -> Response {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let ip = client_ip(req.headers(), peer);
    let (host, https) = seen(req.headers(), peer);
    let mut r = if !app.guard.allow(ip) {
        if req.uri().path() == "/j/api/ws" {
            app.guard.record(ip, "", "", "limited");
        }
        (StatusCode::TOO_MANY_REQUESTS, "too many requests").into_response()
    } else {
        next.run(req).await
    };
    let h = r.headers_mut();
    let ws = if https { "wss" } else { "ws" };
    let csp = format!(
        "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' blob:; font-src 'self'; connect-src 'self' {ws}://{host}; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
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
    if https {
        set(h, "strict-transport-security", "max-age=31536000");
    }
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
    if !rest.contains('/') && rest.contains('.') && rest != "index.html" {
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

    #[test]
    fn client_address() {
        let mut h = HeaderMap::new();
        let guest: IpAddr = "198.51.100.4".parse().unwrap();
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        // En direct : l'adresse de la connexion, X-Forwarded-For ignoré.
        h.insert("x-forwarded-for", "203.0.113.9".parse().unwrap());
        assert_eq!(client_ip(&h, guest), guest);
        // Par le Core (127.0.0.1) : sa chaîne, la dernière adresse non locale.
        assert_eq!(client_ip(&h, lo), "203.0.113.9".parse::<IpAddr>().unwrap());
        h.insert(
            "x-forwarded-for",
            "1.2.3.4, 198.51.100.4, 127.0.0.1".parse().unwrap(),
        );
        assert_eq!(client_ip(&h, lo), guest);
        h.remove("x-forwarded-for");
        assert_eq!(client_ip(&h, lo), lo);
        assert_eq!(client_ip(&h, "::ffff:198.51.100.4".parse().unwrap()), guest);
    }

    #[test]
    fn access_notice() {
        let s = Settings::default();
        let core = "https://call.strata01";
        assert_eq!(
            notice(&s, Some((8443, false)), core, Via::Core),
            (None, Some("Invités par le Core".into()))
        );
        assert!(notice(&s, None, "http://127.0.0.1:18107", Via::Core)
            .0
            .is_none());
        assert!(notice(&s, None, "http://[::1]:18107", Via::Core)
            .0
            .is_none());
        assert!(notice(&s, None, "http://10.0.0.5:18107", Via::Core)
            .0
            .unwrap()
            .contains("HTTPS"));
        assert!(notice(&s, None, "https://203.0.113.9", Via::Guess)
            .0
            .unwrap()
            .contains("Aucun"));
        assert!(notice(&s, Some((443, false)), "https://x", Via::Public)
            .0
            .unwrap()
            .contains("auto-signé"));
        assert_eq!(
            notice(&s, Some((443, true)), "https://x", Via::Public),
            (None, None)
        );
        assert!(
            notice(&s, Some((8443, true)), "https://x:8443", Via::Public)
                .1
                .is_some()
        );
        assert_eq!(notice(&s, None, "https://x", Via::Url), (None, None));
    }

    #[test]
    fn link_base() {
        let s = Settings {
            public_ip: "203.0.113.7".into(),
            ..Settings::default()
        };
        // L'écouteur public avec un vrai certificat : direct.
        assert_eq!(
            choose(&s, Some((443, true)), Some("https://call.srv.fr")),
            ("https://203.0.113.7".into(), Via::Public)
        );
        // 443 pris, repli auto-signé : le relais du Core en HTTPS d'abord.
        assert_eq!(
            choose(&s, Some((8443, false)), Some("https://call.srv.fr")),
            ("https://call.srv.fr".into(), Via::Core)
        );
        assert_eq!(
            choose(&s, Some((8443, false)), None),
            ("https://203.0.113.7:8443".into(), Via::Public)
        );
        assert_eq!(
            choose(&s, None, Some("http://10.0.0.5:18107")),
            ("http://10.0.0.5:18107".into(), Via::Core)
        );
        assert_eq!(choose(&s, None, None).1, Via::Guess);
        let u = Settings {
            public_url: "https://call.exemple.fr".into(),
            ..s
        };
        assert_eq!(choose(&u, None, None).1, Via::Url);
        assert!(valid_base("https://call.srv.fr"));
        assert!(valid_base("http://10.0.0.5:18107"));
        assert!(!valid_base("https://x/y"));
        assert!(!valid_base("javascript:x"));
    }
}
