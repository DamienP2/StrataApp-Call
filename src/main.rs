//! Strata Call : des invités en visio depuis leur navigateur (téléphone ou ordinateur, sans rien
//! installer), testés puis placés par la régie sur quatre canaux qui sortent vers les flux du
//! serveur (ST 2110 « Call 1…4 », image et micro de l'invité). Chaque invité reçoit son retour
//! (image et son) et l'intercom de la régie ; un entretien Off s'enregistre. Un plugin derrière le
//! Core (docs/APPLIS.md du Core) : il écoute sur `STRATA_APP_BIND` (la régie, le Core, les
//! autres plugins), le Core le relaie et dit qui est connecté. Les invités arrivent par un autre
//! écouteur, public, en HTTPS seulement (`public.rs`) : la page, la signalisation, le relais TURN.
mod api;
mod channels;
mod config;
mod core;
mod demo;
mod engine;
mod ext;
mod gate;
mod guard;
mod hands;
mod hub;
mod image;
mod invites;
mod jitter;
mod mail;
mod media;
mod model;
mod mos;
mod off;
mod outputs;
mod pace;
mod pictures;
mod public;
mod rt;
mod rtc;
mod signal;
mod strata;
mod tally;
mod turn;
mod user;

use axum::{
    extract::{ConnectInfo, State},
    http::{header, HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use strata_mxl::Mxl;
use user::User;

use config::Settings;

extern "C" {
    fn tzset();
}

pub type ApiResult<T> = Result<T, (StatusCode, String)>;

/// Du travail bloquant hors des fils d'axum.
pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

pub struct App {
    pub data_dir: PathBuf,
    pub core: core::Core,
    pub hub: hub::Hub,
    pub media: channels::Media,
    /// Les images en direct de la page Canaux.
    pub pictures: Arc<pictures::Pictures>,
    /// Les compteurs de fluidité des canaux et du son.
    pub fluidity: engine::Meters,
    pub off: off::Off,
    pub outputs: outputs::Outputs,
    /// Le poste qui commande chaque canal.
    pub hands: hands::Hands,
    pub demo: Option<Arc<demo::Demo>>,
    pub guard: guard::Guard,
    pub turn: Arc<turn::Turn>,
    /// Les invités venus par Strata Gate.
    pub gate: gate::Gate,
    pub turn_secret: Vec<u8>,
    /// L'état du côté public : (écouteur, erreur).
    pub public: Mutex<Vec<(String, Option<String>)>>,
    pub mos: mos::Mos,
    pub mail_wake: tokio::sync::Notify,
    /// L'écouteur public HTTPS qui tourne : son port effectif, et un certificat reconnu par les
    /// navigateurs (Let's Encrypt ou fichiers) ou non (auto-signé).
    pub public_https: Mutex<Option<(u16, bool)>>,
    /// L'adresse par laquelle le Core relaie Call (`https://call.serveur` ou
    /// `https://10.0.0.5:18107`), apprise des requêtes de la régie ; gardée dans `relay-base.txt`.
    pub relay_base: Mutex<Option<String>>,
    settings: RwLock<Arc<Settings>>,
    write: Mutex<()>,
    mxl: Mutex<Option<Arc<Mxl>>>,
    failed: Mutex<Option<String>>,
}

impl App {
    pub fn settings(&self) -> Arc<Settings> {
        self.settings.read().unwrap().clone()
    }

    pub fn set_settings(&self, mut s: Settings) -> std::io::Result<()> {
        let _w = self.write.lock().unwrap();
        s.clamp();
        s.save(&self.data_dir)?;
        *self.settings.write().unwrap() = Arc::new(s);
        Ok(())
    }

    /// MXL, ouvert au premier besoin sur le domaine que donne le Core (ou `STRATA_MXL_DOMAIN`).
    pub fn mxl(&self) -> Option<Arc<Mxl>> {
        let mut m = self.mxl.lock().unwrap();
        if m.is_none() {
            let domain = std::env::var("STRATA_MXL_DOMAIN")
                .ok()
                .filter(|d| !d.is_empty())
                .or_else(|| self.core.mxl_domain())?;
            if self.failed.lock().unwrap().as_deref() == Some(domain.as_str()) {
                return None;
            }
            match Mxl::open_at(Path::new(&domain)) {
                Ok(x) => {
                    tracing::info!("MXL {} on {domain}", x.version);
                    *m = Some(Arc::new(x));
                }
                Err(e) => {
                    tracing::warn!("WARN MXL: {e}");
                    *self.failed.lock().unwrap() = Some(domain);
                }
            }
        }
        m.clone()
    }

    pub fn tmp_dir(&self) -> PathBuf {
        let d = self.data_dir.join("tmp");
        let _ = std::fs::create_dir_all(&d);
        d
    }

    /// Le dossier des enregistrements (`STRATA_STORAGE_RECORDINGS`, donné par le Core).
    pub fn recordings_dir(&self) -> PathBuf {
        std::env::var("STRATA_STORAGE_RECORDINGS")
            .ok()
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.data_dir.join("recordings"))
    }

    /// Le lien d'un invité (côté public).
    pub fn link(&self, token: &str) -> String {
        format!("{}/j/{token}", public::guest_base(self).0)
    }

    /// Le planificateur d'e-mails a peut-être quelque chose à faire.
    pub fn wake_mail(&self) {
        self.mail_wake.notify_one();
    }

    pub fn save(&self) {
        let _w = self.write.lock().unwrap();
        self.hub.save(&self.data_dir);
    }

    /// Quelque chose a changé : les régies, les invités, les canaux suivent.
    pub fn changed(self: &Arc<Self>) {
        self.hub.bump();
        signal::notify_guests(self);
        self.outputs.poke();
        let a = self.clone();
        tokio::spawn(async move {
            a.media.reconcile(&a).await;
            a.off.relink(&a);
            signal::notify_guests(&a);
            a.hub.bump();
        });
    }

    /// Voit-elle Call ? Tous ceux que le Core laisse passer, avec le droit d'accès s'il le dit.
    pub fn access(&self, u: &User) -> bool {
        u.rights.is_none() || u.can("call.access")
    }
}

/// Un droit propre : sans droits donnés par le Core (développement), tout est permis.
pub fn can(u: &User, right: &str) -> bool {
    u.rights.is_none() || u.can(right)
}

#[derive(rust_embed::RustEmbed)]
#[folder = "web/dist"]
#[allow_missing = true]
struct Web;

pub fn file(path: &str) -> Response {
    match Web::get(path) {
        Some(f) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            let cache = if path.starts_with("assets/") {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            };
            (
                [
                    (header::CONTENT_TYPE, mime.as_ref().to_string()),
                    (header::CACHE_CONTROL, cache.to_string()),
                ],
                f.data,
            )
                .into_response()
        }
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

/// L'interface de la régie : les fichiers construits (`web/dist`), `index.html` pour le reste.
async fn web(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if !path.is_empty() && Web::get(path).is_some() {
        return file(path);
    }
    if Web::get("index.html").is_none() {
        return (
            StatusCode::NOT_FOUND,
            "the interface is not built (web/dist)",
        )
            .into_response();
    }
    file("index.html")
}

/// Le port de l'écouteur interne (`STRATA_APP_BIND`).
pub fn internal_port() -> Option<u16> {
    std::env::var("STRATA_APP_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8107".into())
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse().ok())
}

/// Qui est connecté, ce qu'il peut faire, le serveur.
async fn me(
    State(s): State<Arc<App>>,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    me: User,
) -> Json<Value> {
    public::learn_relay(&s, &headers, from.ip());
    let rights = json!({
        "access": s.access(&me),
        "place": can(&me, "call.place"),
        "hang": can(&me, "call.hang"),
        "device": can(&me, "call.device"),
        "equipment": can(&me, "call.equipment"),
        "return": can(&me, "call.return"),
        "talk": can(&me, "call.talk"),
        "invite": can(&me, "call.invite") && me.prepares(None),
        "inviteEdit": can(&me, "call.invite.edit") && me.prepares(None),
        "contacts": can(&me, "call.contacts"),
        "off": can(&me, "call.off"),
        "offListen": can(&me, "call.off.listen"),
        "offDelete": can(&me, "call.off.delete"),
    });
    Json(json!({
        "user": &me,
        "rights": rights,
        // Les entrées et les canaux de son poste (Core › Postes) ; null : tout.
        "inputs": me.inputs,
        "outputs": me.outputs,
        "prep": me.prep,
        "hand": hands::Hand::of(&me).map(|h| h.id),
        "version": env!("CARGO_PKG_VERSION"),
        "server": std::env::var("STRATA_SERVER_NAME").unwrap_or_default(),
        "demo": s.demo.is_some(),
        "cockpit": headers.get("x-strata-cockpit").and_then(|v| v.to_str().ok()),
    }))
}

async fn access(State(s): State<Arc<App>>, me: User) -> Json<Value> {
    Json(json!({ "access": s.access(&me) }))
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                "info,rtc=warn,rtc_ice=warn,rtc_dtls=error,rtc_sctp=warn,webrtc=warn".into()
            }),
        )
        .with_ansi(false)
        .init();
    if std::env::args().any(|a| a == "--version" || a == "-V") {
        println!("strata-call {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let bind = std::env::var("STRATA_APP_BIND").unwrap_or_else(|_| "127.0.0.1:8107".into());
    let data_dir =
        PathBuf::from(std::env::var("STRATA_APP_DATA").unwrap_or_else(|_| "data".into()));
    let core_url =
        std::env::var("STRATA_CORE_URL").unwrap_or_else(|_| "http://127.0.0.1:8080".into());
    if let Err(e) = std::fs::create_dir_all(&data_dir) {
        tracing::error!("ERROR cannot create {}: {e}", data_dir.display());
    }
    #[allow(deprecated)]
    let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
    let demo = std::env::var("STRATA_CALL_DEMO")
        .is_ok_and(|v| v == "1")
        .then(|| Arc::new(demo::Demo::new()));
    let turn_secret = public::secret(&data_dir);
    let settings = Settings::load(&data_dir);
    let app = Arc::new_cyclic(|me: &std::sync::Weak<App>| {
        let (m1, m2) = (me.clone(), me.clone());
        let turn = turn::Turn::new(
            turn_secret.clone(),
            "strata-call",
            public::policy(&settings),
            Box::new(move |id| m1.upgrade().is_some_and(|a| invites::relay_allowed(&a, id))),
            Box::new(move |ip, id, what| {
                if let Some(a) = m2.upgrade() {
                    let name = a
                        .hub
                        .invites
                        .lock()
                        .unwrap()
                        .iter()
                        .find(|i| i.id == id)
                        .map(|i| i.name.clone())
                        .unwrap_or_default();
                    a.guard.record(ip, id, &name, what);
                }
            }),
        );
        // Le relais des invités venus par Gate : leur adresse n'est connue que de la page.
        let (m1, m2) = (me.clone(), me.clone());
        let gate = gate::Gate::new(turn::Turn::new(
            turn_secret.clone(),
            "strata-call",
            gate::policy(&settings),
            Box::new(move |id| m1.upgrade().is_some_and(|a| invites::relay_allowed(&a, id))),
            Box::new(move |_, id, what| {
                if what != "relay" {
                    if let Some(a) = m2.upgrade() {
                        a.guard.again(id, what);
                    }
                }
            }),
        ));
        App {
            data_dir: data_dir.clone(),
            gate,
            core: core::Core::new(&core_url),
            hub: hub::Hub::load(&data_dir),
            media: channels::Media::new(),
            pictures: Arc::new(pictures::Pictures::new()),
            fluidity: engine::Meters::default(),
            off: off::Off::default(),
            hands: hands::Hands::default(),
            outputs: outputs::Outputs::default(),
            demo: demo.clone(),
            guard: guard::Guard::new(Some(data_dir.join("connections.jsonl"))),
            turn,
            turn_secret: turn_secret.clone(),
            public: Mutex::new(Vec::new()),
            public_https: Mutex::new(None),
            relay_base: Mutex::new(
                std::fs::read_to_string(data_dir.join(public::RELAY_FILE))
                    .ok()
                    .map(|x| x.trim().to_string())
                    .filter(|x| public::valid_base(x)),
            ),
            mos: mos::Mos::default(),
            mail_wake: tokio::sync::Notify::new(),
            settings: RwLock::new(Arc::new(settings.clone())),
            write: Mutex::new(()),
            mxl: Mutex::new(None),
            failed: Mutex::new(None),
        }
    });
    if demo.is_none() && std::env::var("TZ").is_err() {
        // L'heure des e-mails et de « fin de journée » : celle du Core.
        if let Some(tz) = app
            .core
            .shared()
            .ok()
            .and_then(|v| v["clock"]["timezone"].as_str().map(str::to_string))
        {
            std::env::set_var("TZ", tz);
            // SAFETY: relit TZ, avant que les autres fils ne lisent l'heure locale.
            unsafe { tzset() };
        }
    }
    tracing::info!(
        "Strata Call {} on {bind}, Core {core_url}{}",
        env!("CARGO_PKG_VERSION"),
        if demo.is_some() { " (demo)" } else { "" }
    );
    if let Some(d) = &demo {
        d.populate(&app);
        let a = app.clone();
        tokio::spawn(async move { demo::run(a).await });
    }
    {
        let a = app.clone();
        std::thread::Builder::new()
            .name("call-audio".into())
            .spawn(move || engine::run_audio(a))
            .expect("audio thread");
        for n in 1..=model::CHANNELS as u8 {
            let a = app.clone();
            std::thread::Builder::new()
                .name(format!("call{n}-video"))
                .spawn(move || engine::run_video(a, n))
                .expect("video thread");
        }
        pictures::start(app.clone());
        if demo.is_none() {
            let a = app.clone();
            std::thread::Builder::new()
                .name("call-outputs".into())
                .spawn(move || outputs::run(a))
                .expect("outputs thread");
        }
        let a = app.clone();
        tokio::spawn(async move { tally::run(a).await });
        tokio::spawn(invites::scheduler(app.clone()));
        tokio::spawn(public::supervise(app.clone()));
        if demo.is_none() {
            tokio::spawn(gate::run(app.clone()));
        }
        if demo.is_none() {
            let a = app.clone();
            std::thread::Builder::new()
                .name("call-mos".into())
                .spawn(move || mos::Mos::run(a))
                .expect("mos thread");
            tokio::spawn(mos::Mos::watch(app.clone()));
        }
        // Revue toutes les secondes (un lien établi, une source revenue).
        let a = app.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                a.media.reconcile(&a).await;
                a.off.relink(&a);
                signal::notify_guests(&a);
            }
        });
    }
    let router = Router::new()
        .route("/strata/access", get(access))
        .route("/api/me", get(me))
        .merge(strata::routes())
        .merge(gate::routes())
        .merge(mos::routes())
        .merge(api::routes())
        .merge(pictures::routes())
        .merge(ext::routes())
        .merge(signal::routes())
        // L'invité par le relais du Core (`[relay] public = ["/j/"]`), sans compte.
        .merge(public::guest_routes(app.clone()))
        .fallback(web)
        .with_state(app.clone());
    let listener = match tokio::net::TcpListener::bind(&bind).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!("ERROR cannot listen on {bind}: {e}");
            std::process::exit(1);
        }
    };
    let shutdown = async {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM");
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    };
    let _ = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await;
    app.off.stop_recording(&app);
    if demo.is_none() {
        app.outputs.give_back_all(&app);
    }
    app.save();
    tracing::info!("Strata Call stopped");
}
