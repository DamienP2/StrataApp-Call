//! Le moteur : le son toutes les 10 ms, l'image de chaque canal à la cadence des sorties.
//!
//! - Tout est posé à son instant sur l'heure de MXL : l'image N dans le grain N
//!   (`strata_mxl::Pacer` puis `write_uyvy_at`), le son bloc après bloc à la suite
//!   (`pace::AudioPace` puis `write_at`). Jamais « écrire puis dormir une période ».
//! - Ce qui vient de l'invité passe par ses réserves de gigue (`jitter`) : la sortie ne dépend
//!   pas du rythme du réseau.
//! - Les fils de cadence (un par image de canal, un pour le son) tournent en temps réel quand le
//!   Core le permet (`rt`) ; ce qui interroge le Core (les plans, MXL) est fait par un autre fil.
//! - Chaque canal écrit ses flux MXL `call/<n>` (image) et `call/<n>/audio` (le micro de
//!   l'invité, gain et coupure appliqués) ; le Core les envoie vers la destination réglée (flux
//!   ST 2110 « Call n »…). Sans invité : du noir et du silence.
//! - Le micro de l'invité part aussi vers la matrice d'ordres (mode Matrice), sur sa voie du flux
//!   `call/matrix` (la sortie « Matrice », reliée dans le Routage du Core).
//! - Ce que l'invité entend : le son du retour (celui de la source vidéo, ou un son réglé) et,
//!   par-dessus, l'intercom (le port de la matrice, ou la régie qui parle dans Call).
//! - La régie qui écoute (mode Intégré) reçoit le micro des invités écoutés.
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashMap},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use strata_mxl::{AudioReader, AudioWriter, Mxl, Pacer, Uuid, Video, VideoWriter};

use crate::{
    image,
    media::{Feed, H, W},
    model::CHANNELS,
    pace::{AudioPace, Turn, RATE},
    rt, App,
};

/// Les compteurs de fluidité d'un canal, cumulés depuis le lancement.
#[derive(Default)]
pub struct Fluidity {
    /// Images posées plus d'une image après leur instant ; pour le son : blocs écrits en retard.
    late: AtomicU64,
    /// Tops de la sortie sans image nouvelle de l'invité (la précédente répétée).
    repeated: AtomicU64,
    /// Images de l'invité jetées sans être montrées.
    skipped: AtomicU64,
    /// Grains laissés vides ; pour le son : fois où l'écriture est repartie de maintenant.
    holes: AtomicU64,
    /// Fois où la réserve de son de l'invité s'est vidée.
    underruns: AtomicU64,
    /// Le fil de cadence tourne en temps réel.
    realtime: AtomicBool,
}

impl Fluidity {
    pub fn add_skipped(&self, n: u64) {
        self.skipped.fetch_add(n, Ordering::Relaxed);
    }

    pub fn add_underruns(&self, n: u64) {
        self.underruns.fetch_add(n, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub fn get(&self, what: &str) -> u64 {
        match what {
            "late" => &self.late,
            "repeated" => &self.repeated,
            "skipped" => &self.skipped,
            "holes" => &self.holes,
            _ => &self.underruns,
        }
        .load(Ordering::Relaxed)
    }
}

/// Les compteurs de chaque canal (image, réserves de l'invité) et ceux du son.
pub struct Meters {
    channels: Vec<Arc<Fluidity>>,
    pub audio: Fluidity,
}

impl Default for Meters {
    fn default() -> Self {
        Meters {
            channels: (0..CHANNELS).map(|_| Arc::default()).collect(),
            audio: Fluidity::default(),
        }
    }
}

impl Meters {
    pub fn channel(&self, n: u8) -> Arc<Fluidity> {
        self.channels[(n as usize).clamp(1, CHANNELS) - 1].clone()
    }

    /// Les compteurs du canal `n`, pour l'état de la régie : son image (`late`, `holes`), ce
    /// qui vient de l'invité (`repeated`, `skipped`, `underruns`), le son écrit (`audioLate`,
    /// `audioHoles`, commun aux canaux), et si ses fils de cadence tournent en temps réel.
    pub fn view(&self, n: u8) -> Value {
        let (c, a) = (self.channel(n), &self.audio);
        let get = |x: &AtomicU64| x.load(Ordering::Relaxed);
        json!({
            "late": get(&c.late),
            "repeated": get(&c.repeated),
            "skipped": get(&c.skipped),
            "holes": get(&c.holes),
            "underruns": get(&c.underruns),
            "audioLate": get(&a.late),
            "audioHoles": get(&a.holes),
            "realtime": c.realtime.load(Ordering::Relaxed) && a.realtime.load(Ordering::Relaxed),
        })
    }
}

/// 10 ms à 48 kHz.
pub const FRAME: usize = 480;
/// Combien on lit derrière ce que le Core a écrit (20 ms).
const MARGIN: u64 = 960;

/// L'identifiant MXL d'un flux : `uuid:<id>`, sinon d'après son nom.
pub fn flow_uuid(name: &str) -> Option<Uuid> {
    match name.strip_prefix("uuid:") {
        Some(u) => Uuid::parse_str(u).ok(),
        None if !name.is_empty() => Some(strata_mxl::flow_id(name)),
        None => None,
    }
}

/// Le nom MXL de l'image et du son d'un canal.
pub fn channel_flow(n: u8) -> String {
    format!("{}/{n}", crate::core::app_id())
}

/// Le flux de la sortie « Matrice » (son seul : `call/matrix/audio`, une voie par invité).
pub fn matrix_flow() -> String {
    format!("{}/matrix", crate::core::app_id())
}

pub fn db_to_lin(db: f32) -> f32 {
    if db <= crate::model::GAIN_MIN {
        0.0
    } else {
        10f32.powf(db / 20.0)
    }
}

pub fn peak(b: &[f32]) -> f32 {
    b.iter().fold(0.0f32, |m, x| m.max(x.abs()))
}

pub fn to_dbfs(p: f32) -> f32 {
    if p <= 1e-5 {
        -100.0
    } else {
        20.0 * p.log10()
    }
}

/// Un canal (0…) d'un bloc entrelacé ; du silence s'il n'y est pas.
pub fn channel(frame: &[f32], chans: usize, c: usize) -> Vec<f32> {
    let n = frame.len() / chans.max(1);
    if c >= chans {
        return vec![0.0; n];
    }
    (0..n).map(|k| frame[k * chans + c]).collect()
}

/// Les deux premiers canaux d'un bloc entrelacé, en stéréo (un son mono sur les deux).
pub fn stereo(frame: &[f32], chans: usize) -> Vec<f32> {
    let n = frame.len() / chans.max(1);
    let mut out = Vec::with_capacity(2 * n);
    for k in 0..n {
        let l = frame[k * chans];
        let r = if chans > 1 { frame[k * chans + 1] } else { l };
        out.push(l);
        out.push(r);
    }
    out
}

/// Un flux lu : un bloc à chaque tour, à la suite, un peu derrière ce qui est écrit.
struct FlowIn {
    id: Uuid,
    reader: Option<AudioReader>,
    next: Option<u64>,
    buf: Vec<f32>,
    got: bool,
}

impl FlowIn {
    fn new(id: Uuid) -> FlowIn {
        FlowIn {
            id,
            reader: None,
            next: None,
            buf: Vec::new(),
            got: false,
        }
    }

    fn check(&mut self, mxl: &Mxl) {
        if !mxl.is_active(self.id) {
            self.reader = None;
            return;
        }
        if self
            .reader
            .as_ref()
            .is_none_or(|r| mxl.stale(self.id, r.stamp))
        {
            self.reader = None;
            self.next = None;
            if let Ok(r) = mxl.audio_reader(self.id) {
                self.reader = Some(r);
            }
        }
    }

    fn read(&mut self) {
        self.got = false;
        let Some(r) = &self.reader else { return };
        let Some(written) = r.written() else { return };
        let ideal = written.saturating_sub(MARGIN + FRAME as u64);
        let start = match self.next {
            Some(s) if s.abs_diff(ideal) < 4_800 => s,
            _ => ideal,
        };
        if r.read_at(start, FRAME, &mut self.buf) {
            self.next = Some(start + FRAME as u64);
            self.got = true;
        } else {
            self.next = Some(start);
        }
    }

    fn channels(&self) -> usize {
        self.reader.as_ref().map_or(1, |r| r.channels.max(1))
    }
}

struct FlowOut {
    writer: AudioWriter,
    channels: usize,
    buf: Vec<f32>,
}

/// Ce que le son lit et écrit, revu chaque seconde d'après les réglages.
#[derive(Default)]
struct Flows {
    ins: HashMap<String, FlowIn>,
    outs: HashMap<String, FlowOut>,
    failed: BTreeSet<String>,
}

/// Ce que lit et écrit chaque canal.
#[derive(Clone, Default)]
struct Plan {
    /// Le son du retour (nom MXL).
    ret: Option<String>,
    /// Matrice → invité : le son de l'entrée « Matrice » (nom MXL) et la voie (0…).
    mx_rx: Option<(String, usize)>,
    /// Invité → matrice : sa voie (0…) dans `call/matrix`.
    mx_tx: Option<usize>,
}

impl Flows {
    fn sync(&mut self, p: &Planned) {
        let plans = &p.plans;
        let Some(mxl) = p.mxl.as_deref() else {
            self.ins.clear();
            self.outs.clear();
            return;
        };
        let want: BTreeSet<String> = plans
            .iter()
            .flat_map(|p| {
                p.ret
                    .iter()
                    .cloned()
                    .chain(p.mx_rx.iter().map(|x| x.0.clone()))
            })
            .collect();
        self.ins.retain(|n, _| want.contains(n));
        for n in &want {
            let Some(id) = flow_uuid(n) else { continue };
            self.ins
                .entry(n.clone())
                .or_insert_with(|| FlowIn::new(id))
                .check(mxl);
        }
        // Écrits : le son de chaque canal (stéréo), la matrice quand elle a une destination.
        let mut outs: HashMap<String, usize> = HashMap::new();
        for n in 1..=CHANNELS as u8 {
            outs.insert(format!("{}/audio", channel_flow(n)), 2);
        }
        if let Some(ch) = p.matrix {
            outs.insert(format!("{}/audio", matrix_flow()), ch);
        }
        self.outs.retain(|n, o| outs.get(n) == Some(&o.channels));
        for (name, ch) in outs {
            if self.outs.contains_key(&name) {
                continue;
            }
            let Some(id) = flow_uuid(&name) else { continue };
            let label = match name.strip_prefix(&format!("{}/", crate::core::app_id())) {
                Some("matrix/audio") => "Call · matrice".to_string(),
                Some(rest) => format!("Call {}", rest.trim_end_matches("/audio")),
                None => format!("Call · {name}"),
            };
            match mxl.audio_writer(id, &label, ch as u32) {
                Ok(writer) => {
                    self.failed.remove(&name);
                    self.outs.insert(
                        name,
                        FlowOut {
                            writer,
                            channels: ch,
                            buf: vec![0.0; FRAME * ch],
                        },
                    );
                }
                Err(e) => {
                    if self.failed.insert(name.clone()) {
                        tracing::warn!("WARN cannot write {name}: {e}");
                    }
                }
            }
        }
    }
}

/// Le son MXL du retour : le premier son de la source du Core routée sur l'entrée (`a<n>`), ou
/// le nom MXL d'un son gardé d'avant (`2110/<flux>`, un son d'une source).
pub fn sound_mxl(sources: &[crate::core::Source], ret_audio: &str) -> String {
    sources
        .iter()
        .find(|x| x.key == ret_audio)
        .and_then(|x| x.audio.first().cloned())
        .unwrap_or_else(|| ret_audio.to_string())
}

/// La source du Core du son du retour, telle que le Core la lit (`/strata/inputs`) : sa clé, ou
/// celle de la source qui porte le son gardé d'avant ; sinon tel quel.
pub fn sound_source(sources: &[crate::core::Source], ret_audio: &str) -> String {
    if ret_audio.is_empty() || sources.iter().any(|x| x.key == ret_audio) {
        return ret_audio.to_string();
    }
    sources
        .iter()
        .find(|x| x.audio.iter().any(|a| a == ret_audio))
        .map_or_else(|| ret_audio.to_string(), |x| x.key.clone())
}

/// Le plan de chaque canal, d'après les réglages et les sources du Core.
fn plans(app: &App) -> Vec<Plan> {
    let s = app.settings();
    let matrix = !s.builtin();
    let mx_in = (matrix && !s.matrix_in.is_empty()).then_some(&s.matrix_in);
    let sources = if mx_in.is_some()
        || s.channels
            .iter()
            .any(|c| !c.ret_audio.is_empty() || !c.ret_video.is_empty())
    {
        app.core.sources()
    } else {
        Vec::new()
    };
    let mx_in = mx_in.map(|k| sound_mxl(&sources, k));
    let mx_out = matrix && crate::outputs::matrix_dest(app).is_some();
    (1..=CHANNELS as u8)
        .map(|n| {
            let c = s.channel(n);
            let ret = if c.ret_audio.is_empty() {
                sources
                    .iter()
                    .find(|x| x.key == c.ret_video)
                    .and_then(|x| x.audio.first().cloned())
            } else {
                Some(sound_mxl(&sources, &c.ret_audio))
            };
            Plan {
                ret,
                mx_rx: mx_in.clone().map(|m| (m, c.mx_rx_ch as usize - 1)),
                mx_tx: mx_out.then(|| c.mx_tx_ch as usize - 1),
            }
        })
        .collect()
}

/// Les voies de `call/matrix` : la dernière voie réglée, ou plus si le flux ST 2110 son relié en a
/// plus (le Core les envoie dans l'ordre).
fn matrix_channels(plans: &[Plan], dest: Option<&str>, flows: &[crate::core::AudioFlow]) -> usize {
    let used = plans
        .iter()
        .filter_map(|p| p.mx_tx)
        .max()
        .map_or(1, |c| c + 1);
    let sent = dest
        .and_then(|d| d.strip_prefix("2110:"))
        .and_then(|g| {
            flows
                .iter()
                .find(|f| !f.input && f.name == format!("2110/{g}"))
        })
        .map_or(0, |f| f.channels as usize);
    used.max(sent)
}

/// Ce que le son lit dans le Core, revu chaque seconde par un autre fil que le sien (une
/// requête au Core peut attendre plusieurs secondes : jamais dans un fil de cadence).
struct Planned {
    mxl: Option<Arc<Mxl>>,
    plans: Vec<Plan>,
    /// Les voies de `call/matrix` ; `None` : la sortie « Matrice » n'a pas de destination.
    matrix: Option<usize>,
}

impl Default for Planned {
    fn default() -> Self {
        Planned {
            mxl: None,
            plans: vec![Plan::default(); CHANNELS],
            matrix: None,
        }
    }
}

fn planner(app: Arc<App>, out: Arc<Mutex<Arc<Planned>>>) {
    loop {
        let plans = plans(&app);
        let matrix = plans.iter().any(|p| p.mx_tx.is_some()).then(|| {
            let dest = crate::outputs::matrix_dest(&app);
            matrix_channels(&plans, dest.as_deref(), &app.core.audio_flows())
        });
        let p = Planned {
            mxl: app.mxl(),
            plans,
            matrix,
        };
        *out.lock().unwrap() = Arc::new(p);
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// L'échantillon de l'instant `ns`.
fn sample_at(ns: u64) -> u64 {
    (ns as u128 * RATE as u128 / 1_000_000_000) as u64
}

/// Le son, par blocs de 10 ms à la suite sur l'heure de MXL, tant que Call tourne.
pub fn run_audio(app: Arc<App>) {
    let planned: Arc<Mutex<Arc<Planned>>> = Arc::default();
    {
        let (a, p) = (app.clone(), planned.clone());
        std::thread::Builder::new()
            .name("call-plan".into())
            .spawn(move || planner(a, p))
            .expect("plan thread");
    }
    let stats = &app.fluidity.audio;
    stats
        .realtime
        .store(rt::realtime("Call audio"), Ordering::Relaxed);
    let mut flows = Flows::default();
    let mut plan: Arc<Planned> = Arc::default();
    let mut pace = AudioPace::new(FRAME as u64, 0);
    let started = rt::mono_ns();
    let mut on_mxl = false;
    let mut tick: u64 = 0;
    let mut peaks = [0f32; CHANNELS];
    let mut talk_hold = [0u32; CHANNELS];
    let mut mic = Vec::new();
    let mut gains: Vec<(f32, bool)> = vec![(1.0, false); CHANNELS];
    let matrix_out = format!("{}/audio", matrix_flow());
    loop {
        // L'heure : celle de MXL (les blocs sont posés à leur instant) ; sans MXL, l'horloge
        // monotone.
        if plan.mxl.is_some() != on_mxl {
            on_mxl = plan.mxl.is_some();
            pace.reset();
        }
        let now = match &plan.mxl {
            Some(m) => sample_at(m.now_ns()),
            None => sample_at(rt::mono_ns() - started),
        };
        let (start, gap) = match pace.turn(now) {
            Turn::Wait(d) => {
                rt::sleep(d);
                continue;
            }
            Turn::Write { start, silence } => (start, silence),
        };
        tick += 1;
        if tick % 100 == 1 {
            let p = planned.lock().unwrap().clone();
            if !Arc::ptr_eq(&p, &plan) {
                plan = p;
                flows.sync(&plan);
            }
        }
        stats.late.store(pace.late(), Ordering::Relaxed);
        stats.holes.store(pace.holes(), Ordering::Relaxed);
        if app.demo.is_some() {
            continue;
        }
        let plan = &plan.plans;
        let s = app.settings();
        // La régie (qui tient ce verrou le temps de décrire son état) ne retarde pas le son.
        if let Ok(b) = app.hub.board.try_lock() {
            for (g, c) in gains.iter_mut().zip(&b.channels) {
                *g = (db_to_lin(c.gain), c.mute);
            }
        }
        let rt = app.media.snapshot();
        for f in flows.ins.values_mut() {
            f.read();
        }
        for o in flows.outs.values_mut() {
            o.buf.fill(0.0);
        }
        let ops = app.hub.ops();
        let op_mics: Vec<(Arc<crate::hub::Op>, Vec<f32>)> = ops
            .iter()
            .map(|o| {
                let mut v = Vec::new();
                o.pull(FRAME, &mut v);
                (o.clone(), v)
            })
            .collect();
        let mut mics: Vec<Option<Vec<f32>>> = vec![None; CHANNELS];
        let mut talking = [false; CHANNELS];
        for i in 0..CHANNELS {
            let n = i as u8 + 1;
            let (g, mute) = gains[i];
            // Le micro de l'invité.
            if let Some(feed) = &rt[i].feed {
                feed.pull(FRAME, &mut mic);
                let g = if mute { 0.0 } else { g };
                for x in mic.iter_mut() {
                    *x *= g;
                }
                peaks[i] = peaks[i].max(peak(&mic));
                if let Some(o) = flows.outs.get_mut(&format!("{}/audio", channel_flow(n))) {
                    o.buf[..mic.len()].copy_from_slice(&mic);
                }
                // Deux invités sur la même voie : mélangés.
                if let Some(c) = plan[i].mx_tx {
                    if let Some(o) = flows.outs.get_mut(&matrix_out) {
                        if c < o.channels {
                            for k in 0..FRAME {
                                o.buf[k * o.channels + c] += 0.5 * (mic[2 * k] + mic[2 * k + 1]);
                            }
                        }
                    }
                }
                mics[i] = Some(mic.clone());
            }
            // Ce que l'invité entend.
            let Some(ret) = &rt[i].ret else { continue };
            let mut out = vec![0f32; 2 * FRAME];
            if let Some(f) = plan[i]
                .ret
                .as_ref()
                .and_then(|r| flows.ins.get(r))
                .filter(|f| f.got)
            {
                out.copy_from_slice(&stereo(&f.buf, f.channels())[..2 * FRAME]);
            }
            if let Some((name, c)) = &plan[i].mx_rx {
                if let Some(f) = flows.ins.get(name).filter(|f| f.got) {
                    let v = channel(&f.buf, f.channels(), *c);
                    if to_dbfs(peak(&v)) > s.talk_threshold {
                        talk_hold[i] = 100;
                    }
                    for k in 0..FRAME {
                        out[2 * k] += v[k];
                        out[2 * k + 1] += v[k];
                    }
                }
            }
            if s.builtin() {
                for (o, v) in &op_mics {
                    if o.talks_to(n) {
                        talk_hold[i] = talk_hold[i].max(30);
                        for k in 0..FRAME {
                            out[2 * k] += v[k];
                            out[2 * k + 1] += v[k];
                        }
                    }
                }
            }
            for x in out.iter_mut() {
                *x = x.clamp(-1.0, 1.0);
            }
            let _ = ret.try_send(out);
            if talk_hold[i] > 0 {
                talk_hold[i] -= 1;
                talking[i] = true;
            }
        }
        // La régie qui écoute.
        if s.builtin() {
            for o in &ops {
                let ls = o.listening();
                if ls.is_empty() {
                    continue;
                }
                let mut out = vec![0f32; FRAME];
                let mut any = false;
                for n in ls {
                    if let Some(Some(m)) = mics.get(n as usize - 1) {
                        any = true;
                        for k in 0..FRAME {
                            out[k] += 0.5 * (m[2 * k] + m[2 * k + 1]);
                        }
                    }
                }
                if any {
                    o.send_pcm(&out);
                }
            }
        }
        // Chaque bloc à son instant, à la suite du précédent ; un trou (le fil arrêté trop
        // longtemps) est d'abord écrit en silence.
        for (name, o) in flows.outs.iter_mut() {
            let filled = if gap > 0 {
                let quiet = vec![0f32; gap as usize * o.channels];
                o.writer.write_at(start - gap, &quiet)
            } else {
                Ok(())
            };
            if let Err(e) = filled.and_then(|_| o.writer.write_at(start, &o.buf)) {
                if tick.is_multiple_of(500) {
                    tracing::warn!("WARN {name}: {e}");
                }
            }
        }
        if tick.is_multiple_of(5) {
            app.hub
                .set_audio(std::mem::take(&mut peaks).map(to_dbfs), talking);
        }
    }
}

/// L'image de l'invité à montrer à chaque top de la sortie : la plus ancienne de sa réserve,
/// sinon la précédente (tenue 1 s), sinon du noir. Jamais rien : chaque grain est écrit.
#[derive(Default)]
struct Shown {
    feed: Option<Arc<Feed>>,
    last: Option<(Instant, Arc<Vec<u8>>)>,
}

impl Shown {
    fn pick(&mut self, feed: Option<Arc<Feed>>, stats: &Fluidity) -> Option<Arc<Vec<u8>>> {
        let same = match (&self.feed, &feed) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            // Un autre invité : pas l'image du précédent.
            self.feed = feed;
            self.last = None;
        }
        if let Some(f) = self.feed.as_ref().and_then(|f| f.take_frame()) {
            self.last = Some((Instant::now(), f.clone()));
            return Some(f);
        }
        let (t, f) = self.last.as_ref()?;
        if t.elapsed() >= Duration::from_secs(1) {
            self.last = None;
            return None;
        }
        stats.repeated.fetch_add(1, Ordering::Relaxed);
        Some(f.clone())
    }
}

/// L'image d'un canal : à chaque grain de la sortie, à son instant (`strata_mxl::Pacer`), une
/// image de l'invité (`Shown`) ou du noir.
pub fn run_video(app: Arc<App>, n: u8) {
    let stats = app.fluidity.channel(n);
    stats
        .realtime
        .store(rt::realtime(&format!("Call {n} video")), Ordering::Relaxed);
    let black = Arc::new(image::black(W, H));
    let mut writer: Option<(VideoWriter, (u32, u32), Arc<Mxl>)> = None;
    let mut pace = Pacer::new();
    let mut shown = Shown::default();
    let mut failed = false;
    // Ce que l'écrivain a déjà compté (trous, images jetées), et ses échecs d'affilée.
    let (mut holes, mut dropped, mut errors) = (0u64, 0u64, 0u32);
    loop {
        let rate = app.settings().rate();
        if writer.as_ref().is_some_and(|w| w.1 != rate) || errors >= 100 {
            writer = None;
        }
        if writer.is_none() {
            (holes, dropped, errors) = (0, 0, 0);
            pace = Pacer::new();
            // `app.mxl()` peut interroger le Core : seulement tant qu'il n'y a pas d'écrivain.
            let Some(mxl) = app.mxl().filter(|_| app.demo.is_none()) else {
                std::thread::sleep(Duration::from_secs(1));
                continue;
            };
            let id = strata_mxl::flow_id(&channel_flow(n));
            match mxl.video_writer(
                id,
                &format!("Call {n}"),
                &Video {
                    width: W as u32,
                    height: H as u32,
                    rate,
                    interlaced: false,
                },
            ) {
                Ok(w) => {
                    failed = false;
                    writer = Some((w, rate, mxl));
                }
                Err(e) => {
                    if !failed {
                        tracing::warn!("WARN cannot write Call {n}: {e}");
                        failed = true;
                    }
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                }
            }
        }
        let Some((w, _, mxl)) = writer.as_mut() else {
            continue;
        };
        // Le grain de cette image, attendu à son instant.
        let at = pace.wait(w);
        let period = 1_000_000_000 * rate.1.max(1) as u64 / rate.0.max(1) as u64;
        if mxl.now_ns().saturating_sub(w.time_of(at)) > period {
            stats.late.fetch_add(1, Ordering::Relaxed);
        }
        let frame = shown
            .pick(app.media.feed(n), &stats)
            .unwrap_or_else(|| black.clone());
        match w.write_uyvy_at(&frame, W * 2, at) {
            Ok(_) => errors = 0,
            Err(e) => {
                errors += 1;
                tracing::debug!("Call {n}: {e}");
            }
        }
        // Les grains restés vides (le fil plus de deux images en retard) et les images que
        // l'écrivain a refusées (posées en avance sur leur instant).
        stats.holes.fetch_add(w.holes() - holes, Ordering::Relaxed);
        stats.add_skipped(w.dropped() - dropped);
        (holes, dropped) = (w.holes(), w.dropped());
    }
}

/// Les pistes en marche, pour un tour du son.
#[derive(Clone, Default)]
pub struct Rt {
    pub feed: Option<Arc<Feed>>,
    pub ret: Option<std::sync::mpsc::SyncSender<Vec<f32>>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pace::tests::Rng;
    use strata_mxl::{grain_at, sync::place};

    #[test]
    fn the_sound_of_the_return_is_a_source_of_the_core() {
        let src = |key: &str, audio: &[&str]| crate::core::Source {
            key: key.into(),
            audio: audio.iter().map(|a| a.to_string()).collect(),
            ..Default::default()
        };
        let l = [
            src("sdi/c0/1", &["sdi/c0/1/audio"]),
            src("2110/son", &["2110/son"]),
        ];
        // Routée par le Core : sa clé, son premier son.
        assert_eq!(sound_mxl(&l, "sdi/c0/1"), "sdi/c0/1/audio");
        assert_eq!(sound_source(&l, "sdi/c0/1"), "sdi/c0/1");
        // Un son gardé d'avant : sa source pour le Core, le même son lu.
        assert_eq!(sound_source(&l, "sdi/c0/1/audio"), "sdi/c0/1");
        assert_eq!(sound_mxl(&l, "sdi/c0/1/audio"), "sdi/c0/1/audio");
        assert_eq!(sound_source(&l, ""), "");
        assert_eq!(sound_source(&l, "2110/autre"), "2110/autre");
    }

    #[test]
    fn matrix_channels_cover_every_guest() {
        let plan = |tx: Option<usize>| Plan {
            mx_tx: tx,
            ..Plan::default()
        };
        let plans = vec![plan(Some(0)), plan(None), plan(Some(5)), plan(Some(2))];
        let flows = vec![
            crate::core::AudioFlow {
                name: "2110/odin-tx".into(),
                label: "Odin".into(),
                input: false,
                channels: 8,
            },
            crate::core::AudioFlow {
                name: "2110/odin-rx".into(),
                label: "Odin".into(),
                input: true,
                channels: 16,
            },
        ];
        // Jusqu'à la dernière voie réglée, ou les voies du flux ST 2110 relié.
        assert_eq!(matrix_channels(&plans, None, &flows), 6);
        assert_eq!(matrix_channels(&plans, Some("2110:odin-tx"), &flows), 8);
        assert_eq!(matrix_channels(&plans, Some("2110:odin-rx"), &flows), 6);
        assert_eq!(matrix_channels(&plans, Some("ndi:x"), &flows), 6);
        assert_eq!(matrix_channels(&[plan(None)], None, &flows), 1);
        assert_eq!(matrix_flow(), format!("{}/matrix", crate::core::app_id()));
    }

    /// L'instant (ns) du début du grain `index` (`VideoWriter::time_of`).
    fn time_of(index: u64, rate: (u64, u64)) -> u64 {
        (index as u128 * 1_000_000_000 * rate.1 as u128).div_ceil(rate.0 as u128) as u64
    }

    /// Le fil d'image de `run_video` sur une horloge simulée. `strata_mxl::Pacer` et
    /// `VideoWriter` demandent la bibliothèque MXL : leur arithmétique est rejouée ici pas pour
    /// pas (`Pacer::wait`, `VideoWriter::place_at`), avec les vrais `grain_at` et `place`.
    struct Sim {
        rate: (u64, u64),
        now: u64,
        /// `Pacer` : le prochain grain, les grains sautés.
        at: Option<u64>,
        skipped: u64,
        /// `VideoWriter` : le dernier grain écrit, les trous, les images refusées.
        last: Option<u64>,
        holes: u64,
        dropped: u64,
        written: Vec<u64>,
        late: u64,
    }

    impl Sim {
        fn new(rate: (u64, u64)) -> Sim {
            Sim {
                rate,
                now: 1_765_000_000_123_456_789,
                at: None,
                skipped: 0,
                last: None,
                holes: 0,
                dropped: 0,
                written: Vec::new(),
                late: 0,
            }
        }

        /// `Pacer::wait`, le réveil à `wake` ns de l'échéance (avant ou après).
        fn wait(&mut self, wake: i64) -> u64 {
            let index_at = |ns| grain_at(ns, self.rate, false);
            let mut at = self.at.unwrap_or_else(|| index_at(self.now) + 1);
            if time_of(at, self.rate) > self.now + 1_000_000_000 {
                at = index_at(self.now) + 1;
            }
            let due = time_of(at, self.rate);
            if due > self.now {
                self.now = (due as i64 + wake) as u64;
            } else if index_at(self.now) > at + 2 {
                self.skipped += index_at(self.now) - at;
                at = index_at(self.now);
            }
            self.at = Some(at + 1);
            at
        }

        /// `write_uyvy_at` (son placement), puis le travail du tour (`work` ns).
        fn write(&mut self, at: u64, work: u64) {
            let period = 1_000_000_000 * self.rate.1 / self.rate.0;
            if self.now.saturating_sub(time_of(at, self.rate)) > period {
                self.late += 1;
            }
            match place(self.last, at, 1, 10 * self.rate.0 / self.rate.1) {
                Some(i) => {
                    if let Some(l) = self.last.filter(|l| i > l + 1) {
                        self.holes += i - l - 1;
                    }
                    self.last = Some(i);
                    self.written.push(i);
                }
                None => self.dropped += 1,
            }
            self.now += work;
        }
    }

    const RATES: [(u64, u64); 4] = [(25, 1), (50, 1), (30000, 1001), (60000, 1001)];

    /// Dix minutes à 25p, 50p, 29,97p et 59,94p, le réveil à ± 2 ms de chaque échéance et 1 à
    /// 3 ms de travail par image : chaque grain est écrit une fois, dans l'ordre, sans trou.
    #[test]
    fn ten_minutes_on_the_grid_leave_no_empty_and_no_repeated_grain() {
        for rate in RATES {
            let mut rng = Rng(0x9E37_79B9 ^ rate.0);
            let mut sim = Sim::new(rate);
            let frames = 600 * rate.0 / rate.1;
            for _ in 0..frames {
                let at = sim.wait(rng.around(2e6) as i64);
                sim.write(at, 1_000_000 + (rng.unit() * 2e6) as u64);
            }
            assert_eq!(sim.written.len() as u64, frames, "{rate:?}");
            assert!(sim.written.windows(2).all(|w| w[1] == w[0] + 1), "{rate:?}");
            assert_eq!(
                (sim.holes, sim.dropped, sim.skipped, sim.late),
                (0, 0, 0, 0),
                "{rate:?}"
            );
            // Toujours dans le grain de son instant, à la gigue du réveil près : jamais plus
            // d'un grain d'écart avec celui de maintenant.
            let now = grain_at(sim.now, rate, false);
            assert!(
                now.abs_diff(sim.written[sim.written.len() - 1]) <= 1,
                "{rate:?}"
            );
        }
    }

    /// L'ancienne boucle (`write_uyvy` à l'arrivée, puis `sleep(période)`) : un tour dure la
    /// période plus le travail, et un grain reste vide à chaque fois que ce retard cumulé fait
    /// une période. À 25p : environ un par seconde.
    #[test]
    fn the_old_write_then_sleep_loop_left_empty_grains() {
        for (rate, least) in [((25u64, 1u64), 300u64), ((50, 1), 1_200)] {
            let mut rng = Rng(0x2545_F491 ^ rate.0);
            let period = 1_000_000_000 * rate.1 / rate.0;
            let (mut now, mut last, mut holes) = (1_765_000_000_123_456_789u64, None::<u64>, 0);
            let end = now + 600 * 1_000_000_000;
            while now < end {
                let i = grain_at(now, rate, false);
                if last.is_none_or(|l: u64| l as i64 - i as i64 <= 1) {
                    let index = match last {
                        Some(l) if i <= l => l + 1,
                        _ => i,
                    };
                    holes += last.map_or(0, |l| index - l - 1);
                    last = Some(index);
                }
                now += period + 1_000_000 + (rng.unit() * 1e6) as u64;
            }
            assert!(holes >= least, "{rate:?}: {holes}");
        }
    }

    /// Un arrêt du fil de moins de trois images se rattrape (les images en retard sont posées à
    /// la suite, chacune dans son grain) ; au-delà, les grains passés restent vides, comptés.
    #[test]
    fn a_stall_is_caught_up_within_three_frames_and_counted_beyond() {
        for rate in RATES {
            let period = 1_000_000_000 * rate.1 / rate.0;
            let mut sim = Sim::new(rate);
            for k in 0..2_000u64 {
                let at = sim.wait(0);
                // Tous les 500 tours : le fil arrêté 2,6 périodes.
                let stall = k % 500 == 250;
                sim.write(at, if stall { period * 26 / 10 } else { 1_000_000 });
            }
            assert_eq!((sim.holes, sim.dropped, sim.skipped), (0, 0, 0), "{rate:?}");
            assert!(sim.written.windows(2).all(|w| w[1] == w[0] + 1));
            assert_eq!(sim.late, 4, "{rate:?}");
            // 6,5 périodes d'arrêt : cinq grains passés restent vides, une fois, et l'écriture
            // est de nouveau dans le grain de maintenant.
            let mut sim = Sim::new(rate);
            for k in 0..2_000u64 {
                let at = sim.wait(0);
                sim.write(at, if k == 999 { period * 13 / 2 } else { 1_000_000 });
            }
            assert_eq!((sim.holes, sim.skipped, sim.dropped), (5, 5, 0), "{rate:?}");
            let now = grain_at(sim.now, rate, false);
            assert!(
                now.abs_diff(sim.written[sim.written.len() - 1]) <= 1,
                "{rate:?}"
            );
        }
    }

    /// Un canal avec un invité écrit une image à chaque top, quoi qu'il arrive du réseau : la
    /// nouvelle, sinon la précédente (comptée), et pas celle d'un autre invité.
    #[test]
    fn every_tick_has_a_picture_while_the_guest_sends() {
        let stats = Arc::new(Fluidity::default());
        let feed = Feed::new(stats.clone());
        let mut shown = Shown::default();
        assert!(shown.pick(None, &stats).is_none());
        assert!(shown.pick(Some(feed.clone()), &stats).is_none());
        feed.push_frame(vec![1]);
        feed.push_frame(vec![2]);
        let seen: Vec<u8> = (0..5)
            .map(|_| shown.pick(Some(feed.clone()), &stats).unwrap()[0])
            .collect();
        assert_eq!(seen, [1, 2, 2, 2, 2]);
        assert_eq!(stats.get("repeated"), 3);
        // Un autre invité sur le canal : du noir jusqu'à sa première image.
        let other = Feed::new(stats.clone());
        assert!(shown.pick(Some(other.clone()), &stats).is_none());
        other.push_frame(vec![9]);
        assert_eq!(shown.pick(Some(other), &stats).unwrap()[0], 9);
        assert_eq!(stats.get("repeated"), 3);
    }

    #[test]
    fn audio_helpers() {
        let frame: Vec<f32> = (0..12).map(|x| x as f32).collect();
        assert_eq!(channel(&frame, 4, 1), vec![1.0, 5.0, 9.0]);
        assert_eq!(channel(&frame, 4, 7), vec![0.0; 3]);
        assert_eq!(
            stereo(&[1.0, 2.0, 3.0], 1),
            vec![1.0, 1.0, 2.0, 2.0, 3.0, 3.0]
        );
        assert_eq!(stereo(&frame, 4)[..4], [0.0, 1.0, 4.0, 5.0]);
        assert_eq!(db_to_lin(0.0), 1.0);
        assert_eq!(db_to_lin(-40.0), 0.0);
        assert!((db_to_lin(-6.0) - 0.501).abs() < 0.01);
        assert_eq!(to_dbfs(0.0), -100.0);
        assert!((to_dbfs(1.0)).abs() < 1e-6);
        assert_eq!(flow_uuid("2110/x"), Some(strata_mxl::flow_id("2110/x")));
        assert_eq!(flow_uuid(""), None);
        assert_eq!(channel_flow(3), "call/3");
    }
}
