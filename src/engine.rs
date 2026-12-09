//! Le moteur : le son toutes les 10 ms, l'image de chaque canal à la cadence des sorties.
//!
//! - Chaque canal écrit ses flux MXL `call/<n>` (image) et `call/<n>/audio` (le micro de
//!   l'invité, gain et coupure appliqués) ; le Core les envoie vers la destination réglée (flux
//!   ST 2110 « Call n »…). Sans invité : du noir et du silence.
//! - Le micro de l'invité part aussi vers la matrice d'ordres (mode Matrice), sur le canal réglé.
//! - Ce que l'invité entend : le son du retour (celui de la source vidéo, ou un son réglé) et,
//!   par-dessus, l'intercom (le port de la matrice, ou la régie qui parle dans Call).
//! - La régie qui écoute (mode Intégré) reçoit le micro des invités écoutés.
use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
    time::{Duration, Instant},
};
use strata_mxl::{AudioReader, AudioWriter, Mxl, Uuid, Video, VideoWriter};

use crate::{
    image,
    media::{Feed, H, W},
    model::CHANNELS,
    App,
};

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
    mx_rx: Option<(String, usize)>,
    mx_tx: Option<(String, usize)>,
}

impl Flows {
    fn sync(&mut self, app: &App, mxl: Option<&Mxl>, plans: &[Plan]) {
        let Some(mxl) = mxl else {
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
        // Écrits : le son de chaque canal (stéréo), la matrice (autant de canaux que son flux).
        let flows = app.core.audio_flows();
        let mut outs: HashMap<String, usize> = HashMap::new();
        for n in 1..=CHANNELS as u8 {
            outs.insert(format!("{}/audio", channel_flow(n)), 2);
        }
        for p in plans {
            if let Some((name, c)) = &p.mx_tx {
                let ch = flows
                    .iter()
                    .find(|f| &f.name == name)
                    .map(|f| f.channels as usize)
                    .unwrap_or(0)
                    .max(c + 1);
                let e = outs.entry(name.clone()).or_insert(0);
                *e = (*e).max(ch);
            }
        }
        self.outs.retain(|n, o| outs.get(n) == Some(&o.channels));
        for (name, ch) in outs {
            if self.outs.contains_key(&name) {
                continue;
            }
            let Some(id) = flow_uuid(&name) else { continue };
            let label = match name.strip_prefix(&format!("{}/", crate::core::app_id())) {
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

/// Le plan de chaque canal, d'après les réglages et les sources du Core.
fn plans(app: &App) -> Vec<Plan> {
    let s = app.settings();
    let sources = if s
        .channels
        .iter()
        .any(|c| c.ret_audio.is_empty() && !c.ret_video.is_empty())
    {
        app.core.sources()
    } else {
        Vec::new()
    };
    (1..=CHANNELS as u8)
        .map(|n| {
            let c = s.channel(n);
            let ret = if c.ret_audio.is_empty() {
                sources
                    .iter()
                    .find(|x| x.key == c.ret_video)
                    .and_then(|x| x.audio.first().cloned())
            } else {
                Some(c.ret_audio.clone())
            };
            let matrix = !s.builtin();
            Plan {
                ret,
                mx_rx: (matrix && !c.mx_rx.is_empty())
                    .then(|| (c.mx_rx.clone(), c.mx_rx_ch as usize - 1)),
                mx_tx: (matrix && !c.mx_tx.is_empty())
                    .then(|| (c.mx_tx.clone(), c.mx_tx_ch as usize - 1)),
            }
        })
        .collect()
}

/// Le son, toutes les 10 ms, tant que Call tourne.
pub fn run_audio(app: Arc<App>) {
    let mut flows = Flows::default();
    let mut plan: Vec<Plan> = vec![Plan::default(); CHANNELS];
    let mut next = Instant::now();
    let mut tick: u64 = 0;
    let mut peaks = [0f32; CHANNELS];
    let mut talk_hold = [0u32; CHANNELS];
    let mut mic = Vec::new();
    loop {
        next += Duration::from_millis(10);
        let now = Instant::now();
        if now > next + Duration::from_millis(50) {
            next = now;
        } else if next > now {
            std::thread::sleep(next - now);
        }
        tick += 1;
        if tick % 100 == 1 {
            plan = plans(&app);
            let mxl = app.mxl();
            flows.sync(&app, mxl.as_deref(), &plan);
        }
        if app.demo.is_some() {
            continue;
        }
        let s = app.settings();
        let (gains, rt) = {
            let b = app.hub.board.lock().unwrap();
            let gains: Vec<(f32, bool)> = b
                .channels
                .iter()
                .map(|c| (db_to_lin(c.gain), c.mute))
                .collect();
            (gains, app.media.snapshot())
        };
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
                if let Some((name, c)) = &plan[i].mx_tx {
                    if let Some(o) = flows.outs.get_mut(name) {
                        if *c < o.channels {
                            for k in 0..FRAME {
                                o.buf[k * o.channels + c] = 0.5 * (mic[2 * k] + mic[2 * k + 1]);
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
        for (name, o) in flows.outs.iter_mut() {
            if let Err(e) = o.writer.write_interleaved(&o.buf) {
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

/// L'image d'un canal, à la cadence des sorties : la dernière image de l'invité (tenue 1 s), sinon
/// du noir.
pub fn run_video(app: Arc<App>, n: u8) {
    let black = Arc::new(image::black(W, H));
    let mut writer: Option<(VideoWriter, (u32, u32))> = None;
    let mut failed = false;
    loop {
        let rate = app.settings().rate();
        let period = Duration::from_secs_f64(rate.1 as f64 / rate.0 as f64);
        let Some(mxl) = app.mxl().filter(|_| app.demo.is_none()) else {
            writer = None;
            std::thread::sleep(Duration::from_secs(1));
            continue;
        };
        if writer.as_ref().is_some_and(|w| w.1 != rate) {
            writer = None;
        }
        if writer.is_none() {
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
                    writer = Some((w, rate));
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
        let feed: Option<Arc<Feed>> = app.media.feed(n);
        let frame = feed
            .and_then(|f| f.frame.lock().unwrap().clone())
            .filter(|(t, _)| t.elapsed() < Duration::from_secs(1))
            .map(|(_, f)| f)
            .unwrap_or_else(|| black.clone());
        if let Some((w, _)) = writer.as_mut() {
            if w.ahead() <= 1 {
                if let Err(e) = w.write_uyvy(&frame, W * 2) {
                    tracing::debug!("Call {n}: {e}");
                }
            }
        }
        std::thread::sleep(period);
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
