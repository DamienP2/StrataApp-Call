//! Les images et le son, par ffmpeg (comme Air) : webrtc-rs ne fait que le transport.
//!
//! - **Arrivée** (un invité sur un canal) : son RTP (H.264 ou VP8, Opus) part vers deux ffmpeg
//!   qui décodent ; l'image sort en UYVY 1920 × 1080 (cadrée selon le format du canal), le son en
//!   float32 48 kHz stéréo. Le canal les écrit dans ses flux MXL (`engine`).
//! - **Retour** : l'image de la source réglée (MXL) est codée en H.264 (ligne de base, latence
//!   faible), le son du retour (mixé avec l'intercom par `engine`) en Opus ; le RTP repart dans les
//!   pistes du lien de l'invité.
//! - **Enregistrement** (Off) : le RTP des deux navigateurs vers un ffmpeg qui écrit le fichier.
use std::{
    io::{Read, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{sync_channel, SyncSender},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use crate::pictures::{guest_slot, return_slot, Pictures};
use crate::{
    engine::Fluidity,
    image,
    jitter::{Frames, Sound},
    model::Fmt,
    rtc::Peer,
};

/// La taille des images des canaux.
pub const W: usize = 1920;
pub const H: usize = 1080;

/// Le programme : `STRATA_FFMPEG`, sinon `ffmpeg` du système.
pub fn ffmpeg() -> PathBuf {
    std::env::var("STRATA_FFMPEG")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("ffmpeg"))
}

/// Un ffmpeg lancé, arrêté quand on le lâche.
pub struct Proc {
    child: Child,
    /// Sa dernière erreur (stderr), pour la régie.
    pub err: Arc<Mutex<Option<String>>>,
}

/// Un ffmpeg qui n'a pas pu partir, en clair.
pub fn spawn_error(e: std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        format!("ffmpeg introuvable ({})", ffmpeg().display())
    } else {
        format!("ffmpeg : {e}")
    }
}

impl Proc {
    pub fn spawn(task: &str, args: &[String], stdin: bool, stdout: bool) -> std::io::Result<Proc> {
        let mut c = Command::new(ffmpeg());
        c.args(["-hide_banner", "-nostats", "-loglevel", "error"])
            .args(args)
            .env("STRATA_TASK", task)
            .stdin(if stdin { Stdio::piped() } else { Stdio::null() })
            .stdout(if stdout {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stderr(Stdio::piped());
        let mut child = c.spawn()?;
        let last = Arc::new(Mutex::new(None));
        // Ses erreurs dans le journal, préfixées, au fil de l'eau (la dernière gardée).
        if let Some(err) = child.stderr.take() {
            let (task, last) = (task.to_string(), last.clone());
            std::thread::spawn(move || {
                use std::io::BufRead;
                let mut n = 0;
                for l in std::io::BufReader::new(err).lines().map_while(Result::ok) {
                    let l = l.trim().to_string();
                    if l.is_empty() {
                        continue;
                    }
                    n += 1;
                    // Les premières au journal (un décodeur qui démarre en dit quelques-unes).
                    if n <= 5 {
                        tracing::warn!("WARN ffmpeg {task}: {l}");
                    } else {
                        tracing::debug!("ffmpeg {task}: {l}");
                    }
                    *last.lock().unwrap() = Some(l);
                }
            });
        }
        Ok(Proc { child, err: last })
    }

    fn stdout(&mut self) -> Option<std::process::ChildStdout> {
        self.child.stdout.take()
    }

    fn stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Arrêt propre (SIGINT : ffmpeg ferme son fichier), puis tué au bout de `wait`.
    pub fn finish(mut self, wait: Duration) {
        unsafe {
            libc::kill(self.child.id() as i32, libc::SIGINT);
        }
        let t = Instant::now();
        while t.elapsed() < wait {
            if !self.alive() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Deux ports UDP locaux libres qui se suivent (RTP pair, RTCP impair) pour un ffmpeg.
pub fn local_ports() -> u16 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    for _ in 0..500 {
        let p = 47000 + ((NEXT.fetch_add(2, Ordering::Relaxed)) % 2000) as u16;
        let a = std::net::UdpSocket::bind(("127.0.0.1", p));
        let b = std::net::UdpSocket::bind(("127.0.0.1", p + 1));
        if a.is_ok() && b.is_ok() {
            return p;
        }
    }
    0
}

/// La description SDP d'un flux RTP reçu en local.
pub fn sdp(streams: &[(u16, &str)]) -> String {
    let mut s = String::from(
        "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=Strata Call\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\n",
    );
    for (port, mime) in streams {
        match mime.to_ascii_lowercase().as_str() {
            "video/h264" => s += &format!("m=video {port} RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=fmtp:96 packetization-mode=1\r\n"),
            "video/vp8" => s += &format!("m=video {port} RTP/AVP 96\r\na=rtpmap:96 VP8/90000\r\n"),
            _ => s += &format!("m=audio {port} RTP/AVP 111\r\na=rtpmap:111 opus/48000/2\r\na=fmtp:111 stereo=1\r\n"),
        }
    }
    s
}

/// Le cadrage de l'image d'un invité dans 1920 × 1080 : 16:9 au mieux (bandes si besoin) ;
/// 9:16 (téléphone vertical) au centre, sur la même image floutée.
pub fn frame_filter(fmt: Fmt) -> String {
    match fmt {
        Fmt::Wide => format!("scale={W}:{H}:force_original_aspect_ratio=decrease,pad={W}:{H}:(ow-iw)/2:(oh-ih)/2,setsar=1,format=uyvy422"),
        Fmt::Tall => format!(
            "split[a][b];[a]scale=480:270:force_original_aspect_ratio=increase,crop=480:270,boxblur=12:2,eq=brightness=-0.12,scale={W}:{H}[bg];\
             [b]scale={W}:{H}:force_original_aspect_ratio=decrease[fg];[bg][fg]overlay=(W-w)/2:(H-h)/2,setsar=1,format=uyvy422"
        ),
    }
}

const RTP_IN: [&str; 12] = [
    "-protocol_whitelist",
    "file,udp,rtp",
    "-fflags",
    "nobuffer",
    "-flags",
    "low_delay",
    "-reorder_queue_size",
    "64",
    "-max_delay",
    "150000",
    "-analyzeduration",
    "1000000",
];

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

/// Ce qui arrive d'un invité, décodé, dans ses réserves de gigue (`jitter`).
pub struct Feed {
    /// Ses images (UYVY W × H) : deux d'avance au plus, prises une par top de la sortie.
    frames: Mutex<Frames<Arc<Vec<u8>>>>,
    /// Quand la dernière image est arrivée.
    arrived: Mutex<Option<Instant>>,
    /// Son son, entrelacé stéréo.
    sound: Mutex<Sound>,
    /// La vignette de la régie.
    pub thumb: Mutex<Option<Vec<u8>>>,
    /// Les compteurs du canal.
    stats: Arc<Fluidity>,
}

impl Feed {
    pub fn new(stats: Arc<Fluidity>) -> Arc<Feed> {
        Arc::new(Feed {
            frames: Mutex::new(Frames::default()),
            arrived: Mutex::new(None),
            sound: Mutex::new(Sound::default()),
            thumb: Mutex::new(None),
            stats,
        })
    }

    /// Une image décodée.
    pub fn push_frame(&self, frame: impl Into<Arc<Vec<u8>>>) {
        let mut q = self.frames.lock().unwrap();
        let before = q.skipped();
        q.push(frame.into());
        self.stats.add_skipped(q.skipped() - before);
        drop(q);
        *self.arrived.lock().unwrap() = Some(Instant::now());
    }

    /// L'image du top de la sortie ; None : rien de neuf.
    pub fn take_frame(&self) -> Option<Arc<Vec<u8>>> {
        let mut q = self.frames.lock().unwrap();
        let before = q.skipped();
        let f = q.take();
        self.stats.add_skipped(q.skipped() - before);
        f
    }

    /// Une image a-t-elle été décodée ?
    pub fn decoded(&self) -> bool {
        self.arrived.lock().unwrap().is_some()
    }

    /// Une image est-elle arrivée il y a moins de 2 s ?
    pub fn live(&self) -> bool {
        self.arrived
            .lock()
            .unwrap()
            .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
    }

    /// Du son décodé (stéréo entrelacé).
    pub fn push_sound(&self, pcm: impl IntoIterator<Item = f32>) {
        self.sound.lock().unwrap().push(pcm);
    }

    /// `n` échantillons stéréo (2 × n valeurs) ; du silence tant que la réserve n'est pas pleine.
    pub fn pull(&self, n: usize, out: &mut Vec<f32>) {
        let mut s = self.sound.lock().unwrap();
        let before = s.underruns();
        s.pull(n, out);
        self.stats.add_underruns(s.underruns() - before);
    }
}

/// L'arrivée d'un invité sur un canal : deux décodeurs.
pub struct Ingest {
    pub guest: String,
    pub fmt: Fmt,
    pub feed: Arc<Feed>,
    pub since: Instant,
    peer: Arc<Peer>,
    ports: (u16, u16),
    stop: Arc<AtomicBool>,
    procs: Vec<Proc>,
}

impl Ingest {
    /// La dernière erreur de ses décodeurs.
    pub fn decoder_error(&self) -> Option<String> {
        self.procs
            .iter()
            .find_map(|p| p.err.lock().unwrap().clone())
    }
}

impl Ingest {
    pub fn start(
        n: u8,
        guest: &str,
        fmt: Fmt,
        peer: Arc<Peer>,
        tmp: &Path,
        stats: Arc<Fluidity>,
        pictures: Arc<Pictures>,
    ) -> Result<Ingest, String> {
        let mime = peer
            .video_mime
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "video/H264".into());
        let (vp, ap) = (local_ports(), local_ports());
        if vp == 0 || ap == 0 {
            return Err("no free local port".into());
        }
        let vs = tmp.join(format!("ch{n}-video.sdp"));
        let a_s = tmp.join(format!("ch{n}-audio.sdp"));
        std::fs::write(&vs, sdp(&[(vp, &mime)])).map_err(|e| e.to_string())?;
        std::fs::write(&a_s, sdp(&[(ap, "audio")])).map_err(|e| e.to_string())?;
        let feed = Feed::new(stats);
        let stop = Arc::new(AtomicBool::new(false));
        let mut a = args(&RTP_IN);
        a.extend([
            "-i".into(),
            vs.display().to_string(),
            "-an".into(),
            "-vf".into(),
            frame_filter(fmt),
        ]);
        a.extend(args(&[
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "uyvy422",
            "-f",
            "rawvideo",
            "pipe:1",
        ]));
        let mut vproc =
            Proc::spawn(&format!("Call {n} · image"), &a, false, true).map_err(spawn_error)?;
        let mut a = args(&RTP_IN);
        a.extend(["-i".into(), a_s.display().to_string(), "-vn".into()]);
        a.extend(args(&[
            "-af",
            "aresample=async=1000",
            "-ac",
            "2",
            "-ar",
            "48000",
            "-f",
            "f32le",
            "pipe:1",
        ]));
        let mut aproc =
            Proc::spawn(&format!("Call {n} · son"), &a, false, true).map_err(spawn_error)?;
        if let Some(mut out) = vproc.stdout() {
            let (feed, stop) = (feed.clone(), stop.clone());
            std::thread::Builder::new()
                .name(format!("call{n}-video-in"))
                .spawn(move || {
                    let mut last_thumb = Instant::now() - Duration::from_secs(1);
                    loop {
                        let mut buf = vec![0u8; W * H * 2];
                        if out.read_exact(&mut buf).is_err() || stop.load(Ordering::Relaxed) {
                            break;
                        }
                        if last_thumb.elapsed() >= Duration::from_millis(250) {
                            last_thumb = Instant::now();
                            *feed.thumb.lock().unwrap() = image::thumb_jpeg(&buf, W, H);
                        }
                        let buf = Arc::new(buf);
                        pictures.offer(guest_slot(n), &buf, W, H);
                        feed.push_frame(buf);
                    }
                })
                .map_err(|e| e.to_string())?;
        }
        if let Some(mut out) = aproc.stdout() {
            let (feed, stop) = (feed.clone(), stop.clone());
            std::thread::Builder::new()
                .name(format!("call{n}-audio-in"))
                .spawn(move || {
                    let mut buf = vec![0u8; 480 * 2 * 4];
                    while let Ok(()) = out.read_exact(&mut buf) {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        feed.push_sound(
                            buf.as_chunks::<4>()
                                .0
                                .iter()
                                .map(|b| f32::from_le_bytes(*b)),
                        );
                    }
                })
                .map_err(|e| e.to_string())?;
        }
        {
            let mut s = peer.sinks.lock().unwrap();
            s.video.push(SocketAddr::from(([127, 0, 0, 1], vp)));
            s.audio.push(SocketAddr::from(([127, 0, 0, 1], ap)));
        }
        peer.key_frame();
        tracing::info!("channel {n}: receiving {guest} ({mime})");
        Ok(Ingest {
            guest: guest.to_string(),
            fmt,
            feed,
            since: Instant::now(),
            peer,
            ports: (vp, ap),
            stop,
            procs: vec![vproc, aproc],
        })
    }
}

impl Drop for Ingest {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let mut s = self.peer.sinks.lock().unwrap();
        s.video.retain(|a| a.port() != self.ports.0);
        s.audio.retain(|a| a.port() != self.ports.1);
    }
}

/// Le retour d'un invité : la source réglée (MXL) en H.264, le son mixé en Opus.
pub struct Return {
    pub guest: String,
    pub audio: SyncSender<Vec<f32>>,
    pub thumb: Arc<Mutex<Option<Vec<u8>>>>,
    /// Une image du retour est partie il y a peu.
    pub live: Arc<AtomicU64>,
    pub since: Instant,
    stop: Arc<AtomicBool>,
}

/// Ce que lit le retour : le flux vidéo MXL de la source.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ReturnSrc {
    pub video: Option<String>,
    pub kbps: u32,
    pub height: u32,
}

async fn rtp_socket() -> Option<(tokio::net::UdpSocket, u16)> {
    let s = tokio::net::UdpSocket::bind("127.0.0.1:0").await.ok()?;
    let p = s.local_addr().ok()?.port();
    Some((s, p))
}

impl Return {
    pub async fn start(
        n: u8,
        guest: &str,
        peer: Arc<Peer>,
        src: ReturnSrc,
        mxl: Option<Arc<strata_mxl::Mxl>>,
        pictures: Arc<Pictures>,
    ) -> Result<Return, String> {
        let stop = Arc::new(AtomicBool::new(false));
        // Le son : float32 → Opus → RTP → la piste.
        let (asock, aport) = rtp_socket().await.ok_or("no local socket")?;
        let a = args(&[
            "-f",
            "f32le",
            "-ar",
            "48000",
            "-ac",
            "2",
            "-i",
            "pipe:0",
            "-c:a",
            "libopus",
            "-application",
            "lowdelay",
            "-frame_duration",
            "20",
            "-b:a",
            "96k",
            "-vbr",
            "off",
            "-flush_packets",
            "1",
            "-f",
            "rtp",
        ]);
        let mut a = a;
        a.push(format!("rtp://127.0.0.1:{aport}?pkt_size=1200"));
        let mut aproc =
            Proc::spawn(&format!("Call {n} · retour son"), &a, true, false).map_err(spawn_error)?;
        let mut stdin = aproc.stdin().ok_or("ffmpeg stdin")?;
        let (tx, rx) = sync_channel::<Vec<f32>>(50);
        {
            let stop = stop.clone();
            std::thread::Builder::new()
                .name(format!("call{n}-ret-audio"))
                .spawn(move || {
                    let _keep = aproc;
                    let mut bytes = Vec::with_capacity(480 * 8);
                    while let Ok(pcm) =
                        rx.recv_timeout(Duration::from_millis(200))
                            .or_else(|e| match e {
                                std::sync::mpsc::RecvTimeoutError::Timeout => Ok(vec![0.0; 960]),
                                d => Err(d),
                            })
                    {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        bytes.clear();
                        bytes.extend(pcm.iter().flat_map(|x| x.to_le_bytes()));
                        if stdin.write_all(&bytes).is_err() {
                            break;
                        }
                    }
                })
                .map_err(|e| e.to_string())?;
        }
        tokio::spawn(crate::rtc::pump(
            asock,
            peer.audio_out.clone(),
            stop.clone(),
        ));
        // L'image : lue dans MXL, codée quand elle arrive (le codeur suit sa taille).
        let thumb = Arc::new(Mutex::new(None));
        let live = Arc::new(AtomicU64::new(0));
        if let (Some(video), Some(mxl)) = (src.video.clone(), mxl) {
            let (vsock, vport) = rtp_socket().await.ok_or("no local socket")?;
            tokio::spawn(crate::rtc::pump(
                vsock,
                peer.video_out.clone(),
                stop.clone(),
            ));
            let (stop, thumb, live) = (stop.clone(), thumb.clone(), live.clone());
            let id = crate::engine::flow_uuid(&video);
            std::thread::Builder::new()
                .name(format!("call{n}-ret-video"))
                .spawn(move || {
                    let Some(id) = id else { return };
                    return_video(n, &mxl, id, vport, src, &stop, &thumb, &live, &pictures);
                })
                .map_err(|e| e.to_string())?;
        }
        tracing::info!("channel {n}: return to {guest}");
        Ok(Return {
            guest: guest.to_string(),
            audio: tx,
            thumb,
            live,
            since: Instant::now(),
            stop,
        })
    }
}

impl Drop for Return {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

#[allow(clippy::too_many_arguments)]
fn return_video(
    n: u8,
    mxl: &strata_mxl::Mxl,
    id: strata_mxl::Uuid,
    port: u16,
    src: ReturnSrc,
    stop: &AtomicBool,
    thumb: &Mutex<Option<Vec<u8>>>,
    live: &AtomicU64,
    pictures: &Pictures,
) {
    let mut follow = strata_mxl::Follow::new(id);
    let mut v210 = Vec::new();
    let mut enc: Option<(Proc, ChildStdin, (usize, usize))> = None;
    let mut last_thumb = Instant::now() - Duration::from_secs(1);
    let period = Duration::from_millis(40);
    let mut next = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        next += period;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
        let Some(r) = follow.reader(mxl) else {
            enc = None;
            continue;
        };
        let (w, h) = (r.video.width as usize, r.video.height as usize);
        if !r.latest_into(Duration::from_secs(1), &mut v210) {
            continue;
        }
        let uyvy = Arc::new(crate::pictures::uyvy(&v210, w, h));
        pictures.offer(return_slot(n), &uyvy, w, h);
        if last_thumb.elapsed() >= Duration::from_millis(500) {
            last_thumb = Instant::now();
            *thumb.lock().unwrap() = image::thumb_jpeg(&uyvy, w, h);
        }
        if enc.as_ref().is_some_and(|e| e.2 != (w, h)) {
            enc = None;
        }
        if enc.is_none() {
            let oh = src.height.max(360) as usize & !1;
            let k = src.kbps.max(300);
            let mut a = args(&["-f", "rawvideo", "-pix_fmt", "uyvy422", "-s"]);
            a.push(format!("{w}x{h}"));
            a.extend(args(&["-r", "25", "-i", "pipe:0", "-vf"]));
            a.push(format!("scale=-2:{oh},format=yuv420p"));
            a.extend(args(&[
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-tune",
                "zerolatency",
                "-profile:v",
                "baseline",
                "-level",
                "3.1",
                "-g",
                "50",
                "-keyint_min",
                "25",
                "-x264-params",
                "repeat-headers=1",
                "-b:v",
            ]));
            a.push(format!("{k}k"));
            a.extend([
                "-maxrate".into(),
                format!("{k}k"),
                "-bufsize".into(),
                format!("{}k", k / 2),
            ]);
            a.extend(args(&["-flush_packets", "1", "-f", "rtp"]));
            a.push(format!("rtp://127.0.0.1:{port}?pkt_size=1200"));
            match Proc::spawn(&format!("Call {n} · retour image"), &a, true, false) {
                Ok(mut p) => match p.stdin() {
                    Some(i) => enc = Some((p, i, (w, h))),
                    None => continue,
                },
                Err(e) => {
                    tracing::warn!("WARN {}", spawn_error(e));
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                }
            }
        }
        if let Some((_, stdin, _)) = enc.as_mut() {
            if stdin.write_all(&uyvy).is_err() {
                enc = None;
            } else {
                live.store(crate::model::now_ms(), Ordering::Relaxed);
            }
        }
    }
}

/// L'enregistrement d'un entretien Off : les deux navigateurs (image et son), mixés (côte à côte,
/// H.264 + AAC en MP4) ou en pistes séparées (VP8 + Opus tels quels, en WebM).
pub struct Recorder {
    pub file: PathBuf,
    pub mixed: bool,
    pub started: u64,
    proc: Option<Proc>,
    peers: Vec<(Arc<Peer>, u16, u16)>,
}

impl Recorder {
    pub fn start(
        dir: &Path,
        tmp: &Path,
        name: &str,
        mixed: bool,
        guest: Arc<Peer>,
        journalist: Arc<Peer>,
    ) -> Result<Recorder, String> {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let ports: Vec<u16> = (0..4).map(|_| local_ports()).collect();
        if ports.contains(&0) {
            return Err("no free local port".into());
        }
        let sdpf = tmp.join(format!("rec-{}.sdp", crate::model::short_id()));
        std::fs::write(
            &sdpf,
            sdp(&[
                (ports[0], "video/VP8"),
                (ports[1], "audio"),
                (ports[2], "video/VP8"),
                (ports[3], "audio"),
            ]),
        )
        .map_err(|e| e.to_string())?;
        let file = dir.join(format!("{name}.{}", if mixed { "mp4" } else { "webm" }));
        let mut a = args(&RTP_IN);
        a.extend(["-i".into(), sdpf.display().to_string()]);
        if mixed {
            a.extend(args(&[
                "-filter_complex",
                "[0:v:0]scale=960:540:force_original_aspect_ratio=decrease,pad=960:540:(ow-iw)/2:(oh-ih)/2,fps=25[g];\
                 [0:v:1]scale=960:540:force_original_aspect_ratio=decrease,pad=960:540:(ow-iw)/2:(oh-ih)/2,fps=25[j];\
                 [g][j]hstack=inputs=2[v];[0:a:0][0:a:1]amix=inputs=2:normalize=0[a]",
                "-map", "[v]", "-map", "[a]", "-c:v", "libx264", "-preset", "veryfast", "-crf", "21", "-pix_fmt", "yuv420p",
                "-c:a", "aac", "-b:a", "160k", "-movflags", "+faststart",
            ]));
        } else {
            a.extend(args(&["-map", "0", "-c", "copy"]));
        }
        a.extend(["-y".into(), file.display().to_string()]);
        let proc =
            Proc::spawn("Call · enregistrement Off", &a, false, false).map_err(spawn_error)?;
        let mut peers = Vec::new();
        for (p, v, au) in [
            (guest, ports[0], ports[1]),
            (journalist, ports[2], ports[3]),
        ] {
            {
                let mut s = p.sinks.lock().unwrap();
                s.video.push(SocketAddr::from(([127, 0, 0, 1], v)));
                s.audio.push(SocketAddr::from(([127, 0, 0, 1], au)));
            }
            p.key_frame();
            peers.push((p, v, au));
        }
        Ok(Recorder {
            file,
            mixed,
            started: crate::model::now_ms(),
            proc: Some(proc),
            peers,
        })
    }

    /// Fin : ffmpeg ferme le fichier (bloquant, quelques secondes au plus).
    pub fn stop(mut self) -> PathBuf {
        self.unhook();
        if let Some(p) = self.proc.take() {
            p.finish(Duration::from_secs(8));
        }
        self.file.clone()
    }

    fn unhook(&mut self) {
        for (p, v, a) in &self.peers {
            let mut s = p.sinks.lock().unwrap();
            s.video.retain(|x| x.port() != *v);
            s.audio.retain(|x| x.port() != *a);
        }
        self.peers.clear();
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.unhook();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdp_and_filters() {
        let s = sdp(&[(47000, "video/H264"), (47002, "audio")]);
        assert!(
            s.contains("m=video 47000 RTP/AVP 96")
                && s.contains("H264/90000")
                && s.contains("opus/48000/2")
        );
        assert!(sdp(&[(1, "video/VP8")]).contains("VP8/90000"));
        assert!(frame_filter(Fmt::Wide).contains("pad=1920:1080"));
        assert!(frame_filter(Fmt::Tall).contains("boxblur"));
        let p = local_ports();
        assert!(p >= 47000 && p.is_multiple_of(2));
    }

    #[test]
    fn a_feed_counts_what_its_reserves_lose() {
        let stats = Arc::new(Fluidity::default());
        let f = Feed::new(stats.clone());
        assert!(!f.decoded() && !f.live() && f.take_frame().is_none());
        for k in 0..6u8 {
            f.push_frame(vec![k]);
        }
        assert!(f.decoded() && f.live());
        // Deux images d'avance au plus : les autres sont jetées, comptées.
        assert_eq!(f.take_frame().map(|x| x[0]), Some(4));
        assert_eq!(f.take_frame().map(|x| x[0]), Some(5));
        assert!(f.take_frame().is_none());
        assert_eq!(stats.get("skipped"), 4);
        // Le son : rien tant que la réserve n'est pas pleine, puis une coupure comptée.
        let mut out = Vec::new();
        f.push_sound(vec![0.5f32; 2 * 960]);
        f.pull(480, &mut out);
        assert_eq!(out, vec![0.0; 960]);
        f.push_sound(vec![0.5f32; 2 * 2_400]);
        for _ in 0..8 {
            f.pull(480, &mut out);
        }
        assert_eq!(out.len(), 960);
        assert_eq!(stats.get("underruns"), 1);
    }
}
