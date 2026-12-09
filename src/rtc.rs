//! Le lien WebRTC avec un navigateur (invité, ou journaliste en Off), par webrtc-rs : ICE, DTLS,
//! SRTP, RTP. Le serveur propose (offre) ; le navigateur répond avec sa caméra et son micro.
//! webrtc-rs ne fait que le transport : ce qui arrive (RTP) part tel quel vers ses « sorties »
//! (les ffmpeg du canal, l'enregistreur, l'autre navigateur en Off) ; ce qui part (le retour) est
//! du RTP déjà codé, écrit dans les pistes locales.
use bytes::BytesMut;
use rtc::{
    interceptor::Registry,
    media_stream::MediaStreamTrack,
    peer_connection::{
        configuration::{
            interceptor_registry::register_default_interceptors,
            media_engine::{MediaEngine, MIME_TYPE_H264, MIME_TYPE_OPUS, MIME_TYPE_VP8},
            setting_engine::SettingEngineBuilder,
            RTCConfigurationBuilder,
        },
        sdp::RTCSessionDescription,
        transport::RTCIceCandidateInit,
    },
    rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication,
    rtp,
    rtp_transceiver::rtp_sender::{
        RTCPFeedback, RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters,
        RTCRtpEncodingParameters, RtpCodecKind,
    },
    shared::marshal::{Marshal, Unmarshal},
};
use serde_json::{json, Value};
use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::mpsc::UnboundedSender;
use webrtc::{
    media_stream::{
        track_local::{static_rtp::TrackLocalStaticRTP, TrackLocal},
        track_remote::{TrackRemote, TrackRemoteEvent},
        Track,
    },
    peer_connection::{
        PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler,
        RTCPeerConnectionIceEvent, RTCPeerConnectionState,
    },
};

/// Les numéros de charge du RTP envoyé aux ffmpeg (fixés, quel que soit le navigateur).
pub const PT_VIDEO: u8 = 96;
pub const PT_AUDIO: u8 = 111;

/// Les codecs proposés : H.264 (Direct : le retour est en H.264) ou VP8 seul (Off : ce qu'un
/// navigateur envoie part tel quel vers l'autre, il faut le même codec des deux côtés).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Profile {
    Direct,
    Off,
}

/// Ce qui règle un lien : l'adresse où il écoute (l'interface publique pour un invité, toutes
/// pour la régie), l'adresse publique annoncée à la place de la locale (NAT 1:1), son port (UDP,
/// et TCP pour ICE-TCP).
#[derive(Clone, Debug, Default)]
pub struct Net {
    pub bind: Option<std::net::IpAddr>,
    pub public_ip: String,
    pub port: u16,
    pub tcp: bool,
}

/// Une candidate ICE annoncée à l'adresse publique : la même, l'adresse remplacée (NAT 1:1).
pub fn announce(candidate: &str, public_ip: &str) -> String {
    if public_ip.is_empty() {
        return candidate.to_string();
    }
    let mut f: Vec<&str> = candidate.split(' ').collect();
    // candidate:<foundation> <component> <transport> <priority> <address> <port> typ <type> …
    if f.len() > 7 && f[6] == "typ" && f[7] == "host" {
        f[4] = public_ip;
    }
    f.join(" ")
}

/// Ce que le lien dit au reste (la signalisation, l'état).
#[derive(Debug)]
pub enum Event {
    Ice(Value),
    State(&'static str),
}

/// Où part le RTP reçu d'un navigateur.
#[derive(Default)]
pub struct Sinks {
    pub video: Vec<SocketAddr>,
    pub audio: Vec<SocketAddr>,
    /// En Off : les pistes de l'autre navigateur.
    pub video_track: Option<Arc<TrackLocalStaticRTP>>,
    pub audio_track: Option<Arc<TrackLocalStaticRTP>>,
}

pub struct Peer {
    pub pc: Box<dyn PeerConnection>,
    pub public_ip: String,
    pub video_out: Arc<TrackLocalStaticRTP>,
    pub audio_out: Arc<TrackLocalStaticRTP>,
    pub sinks: Arc<Mutex<Sinks>>,
    /// Le codec vidéo que le navigateur envoie (« video/H264 », « video/VP8 »).
    pub video_mime: Arc<Mutex<Option<String>>>,
    /// Demander une image clé maintenant.
    pub want_key: Arc<AtomicBool>,
    pub connected: Arc<AtomicBool>,
    /// Paquets reçus (vidéo, son) : la régie voit si quelque chose arrive.
    pub got: Arc<[AtomicU64; 2]>,
    pub closed: Arc<AtomicBool>,
}

fn fb(typ: &str, parameter: &str) -> RTCPFeedback {
    RTCPFeedback {
        typ: typ.into(),
        parameter: parameter.into(),
    }
}

fn h264() -> RTCRtpCodec {
    RTCRtpCodec {
        mime_type: MIME_TYPE_H264.into(),
        clock_rate: 90000,
        channels: 0,
        sdp_fmtp_line: "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"
            .into(),
        rtcp_feedback: vec![
            fb("goog-remb", ""),
            fb("ccm", "fir"),
            fb("nack", ""),
            fb("nack", "pli"),
        ],
    }
}

fn vp8() -> RTCRtpCodec {
    RTCRtpCodec {
        mime_type: MIME_TYPE_VP8.into(),
        clock_rate: 90000,
        channels: 0,
        sdp_fmtp_line: String::new(),
        rtcp_feedback: vec![
            fb("goog-remb", ""),
            fb("ccm", "fir"),
            fb("nack", ""),
            fb("nack", "pli"),
        ],
    }
}

fn opus() -> RTCRtpCodec {
    RTCRtpCodec {
        mime_type: MIME_TYPE_OPUS.into(),
        clock_rate: 48000,
        channels: 2,
        sdp_fmtp_line: "minptime=10;useinbandfec=1;stereo=1".into(),
        rtcp_feedback: vec![],
    }
}

fn local_track(kind: RtpCodecKind, codec: RTCRtpCodec, label: &str) -> Arc<TrackLocalStaticRTP> {
    let mut b = [0u8; 4];
    let _ = getrandom::fill(&mut b);
    let ssrc = u32::from_le_bytes(b);
    Arc::new(TrackLocalStaticRTP::new(MediaStreamTrack::new(
        "strata-call".into(),
        format!("call-{label}"),
        format!("call-{label}"),
        kind,
        vec![RTCRtpEncodingParameters {
            rtp_coding_parameters: RTCRtpCodingParameters {
                ssrc: Some(ssrc),
                ..Default::default()
            },
            codec,
            ..Default::default()
        }],
    )))
}

struct Handler {
    public_ip: String,
    events: UnboundedSender<Event>,
    sinks: Arc<Mutex<Sinks>>,
    video_mime: Arc<Mutex<Option<String>>>,
    want_key: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
    got: Arc<[AtomicU64; 2]>,
    closed: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Handler {
    async fn on_ice_candidate(&self, event: RTCPeerConnectionIceEvent) {
        if let Ok(c) = event.candidate.to_json() {
            let _ = self.events.send(Event::Ice(json!({
                "candidate": announce(&c.candidate, &self.public_ip), "sdpMid": c.sdp_mid, "sdpMLineIndex": c.sdp_mline_index,
            })));
        }
    }

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        let s = match state {
            RTCPeerConnectionState::Connected => {
                self.connected.store(true, Ordering::SeqCst);
                self.want_key.store(true, Ordering::SeqCst);
                "connected"
            }
            RTCPeerConnectionState::Disconnected => "disconnected",
            RTCPeerConnectionState::Failed => {
                self.connected.store(false, Ordering::SeqCst);
                "failed"
            }
            RTCPeerConnectionState::Closed => {
                self.connected.store(false, Ordering::SeqCst);
                self.closed.store(true, Ordering::SeqCst);
                "closed"
            }
            _ => return,
        };
        let _ = self.events.send(Event::State(s));
    }

    async fn on_track(&self, track: Arc<dyn TrackRemote>) {
        let kind = track.kind().await;
        let ssrc = track.ssrcs().await.first().copied().unwrap_or(0);
        let video = kind == RtpCodecKind::Video;
        if video {
            if let Some(c) = track.codec(ssrc).await {
                *self.video_mime.lock().unwrap() = Some(c.mime_type.clone());
            }
            // Une image clé toutes les 2 s, et dès qu'on la demande (un décodeur qui démarre).
            let t = track.clone();
            let want = self.want_key.clone();
            let closed = self.closed.clone();
            tokio::spawn(async move {
                let mut n = 0u32;
                while !closed.load(Ordering::Relaxed) {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    n += 1;
                    if want.swap(false, Ordering::SeqCst) || n.is_multiple_of(8) {
                        let pli = PictureLossIndication {
                            sender_ssrc: 0,
                            media_ssrc: ssrc,
                        };
                        if t.write_rtcp(vec![Box::new(pli)]).await.is_err() {
                            break;
                        }
                    }
                }
            });
        }
        let sinks = self.sinks.clone();
        let got = self.got.clone();
        tokio::spawn(async move {
            let Ok(sock) = tokio::net::UdpSocket::bind("127.0.0.1:0").await else {
                return;
            };
            let mut buf = vec![0u8; 1600];
            while let Some(evt) = track.poll().await {
                let TrackRemoteEvent::OnRtpPacket(mut packet) = evt else {
                    continue;
                };
                got[usize::from(!video)].fetch_add(1, Ordering::Relaxed);
                let (addrs, fwd) = {
                    let s = sinks.lock().unwrap();
                    if video {
                        (s.video.clone(), s.video_track.clone())
                    } else {
                        (s.audio.clone(), s.audio_track.clone())
                    }
                };
                if let Some(t) = fwd {
                    let out = Out::of(&t).await;
                    let _ = out.write(&t, packet.clone()).await;
                }
                if addrs.is_empty() {
                    continue;
                }
                packet.header.payload_type = if video { PT_VIDEO } else { PT_AUDIO };
                packet.header.extension = false;
                packet.header.extensions.clear();
                if let Ok(n) = packet.marshal_to(&mut buf) {
                    for a in addrs {
                        let _ = sock.send_to(&buf[..n], a).await;
                    }
                }
            }
        });
    }
}

/// Un lien neuf : ses pistes de retour, le port UDP réglé, l'adresse publique s'il y en a une.
pub async fn peer(
    profile: Profile,
    net: &Net,
    events: UnboundedSender<Event>,
) -> Result<Peer, String> {
    let mut me = MediaEngine::default();
    let e = |e: rtc::shared::error::Error| e.to_string();
    let video = match profile {
        Profile::Direct => vec![(h264(), 102u8), (vp8(), 96u8)],
        Profile::Off => vec![(vp8(), 96u8)],
    };
    for (c, pt) in &video {
        me.register_codec(
            RTCRtpCodecParameters {
                rtp_codec: c.clone(),
                payload_type: *pt,
            },
            RtpCodecKind::Video,
        )
        .map_err(e)?;
    }
    me.register_codec(
        RTCRtpCodecParameters {
            rtp_codec: opus(),
            payload_type: 111,
        },
        RtpCodecKind::Audio,
    )
    .map_err(e)?;
    let registry = register_default_interceptors(Registry::new(), &mut me).map_err(e)?;
    // Pas de STUN ni de TURN côté serveur : il a son adresse publique (NAT 1:1) ; ce sont les
    // invités qui passent par le relais intégré quand le chemin direct échoue.
    let config = RTCConfigurationBuilder::new().build();
    let se = SettingEngineBuilder::new();
    let sinks = Arc::new(Mutex::new(Sinks::default()));
    let video_mime = Arc::new(Mutex::new(None));
    let want_key = Arc::new(AtomicBool::new(false));
    let connected = Arc::new(AtomicBool::new(false));
    let closed = Arc::new(AtomicBool::new(false));
    let got = Arc::new([AtomicU64::new(0), AtomicU64::new(0)]);
    let handler = Arc::new(Handler {
        public_ip: net.public_ip.clone(),
        events,
        sinks: sinks.clone(),
        video_mime: video_mime.clone(),
        want_key: want_key.clone(),
        connected: connected.clone(),
        got: got.clone(),
        closed: closed.clone(),
    });
    let ip = net
        .bind
        .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
    let pc = PeerConnectionBuilder::new()
        .with_configuration(config)
        .with_media_engine(me)
        .with_setting_engine(se.build())
        .with_interceptor_registry(registry)
        .with_handler(handler)
        .with_udp_addrs(vec![std::net::SocketAddr::new(ip, net.port)])
        .with_tcp_addrs(if net.tcp {
            vec![std::net::SocketAddr::new(ip, net.port)]
        } else {
            vec![]
        })
        .build()
        .await
        .map_err(e)?;
    let send = if profile == Profile::Direct {
        h264()
    } else {
        vp8()
    };
    let video_out = local_track(RtpCodecKind::Video, send, "video");
    let audio_out = local_track(RtpCodecKind::Audio, opus(), "audio");
    pc.add_track(video_out.clone() as Arc<dyn TrackLocal>)
        .await
        .map_err(e)?;
    pc.add_track(audio_out.clone() as Arc<dyn TrackLocal>)
        .await
        .map_err(e)?;
    Ok(Peer {
        pc: Box::new(pc),
        public_ip: net.public_ip.clone(),
        video_out,
        audio_out,
        sinks,
        video_mime,
        want_key,
        connected,
        got,
        closed,
    })
}

impl Peer {
    /// L'offre du serveur.
    pub async fn offer(&self) -> Result<String, String> {
        let o = self
            .pc
            .create_offer(None)
            .await
            .map_err(|e| e.to_string())?;
        self.pc
            .set_local_description(o)
            .await
            .map_err(|e| e.to_string())?;
        let d = self
            .pc
            .local_description()
            .await
            .ok_or("no local description")?;
        Ok(d.sdp
            .lines()
            .map(|l| match l.strip_prefix("a=") {
                Some(c) if c.starts_with("candidate:") => {
                    format!("a={}", announce(c, &self.public_ip))
                }
                _ => l.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\r\n")
            + "\r\n")
    }

    pub async fn answer(&self, sdp: &str) -> Result<(), String> {
        let a = RTCSessionDescription::answer(sdp.to_string()).map_err(|e| e.to_string())?;
        self.pc
            .set_remote_description(a)
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn candidate(&self, c: &Value) -> Result<(), String> {
        let Some(candidate) = c["candidate"].as_str().filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        let init = RTCIceCandidateInit {
            candidate: candidate.to_string(),
            sdp_mid: c["sdpMid"].as_str().map(str::to_string),
            sdp_mline_index: c["sdpMLineIndex"].as_u64().map(|x| x as u16),
            username_fragment: None,
            url: None,
        };
        self.pc
            .add_ice_candidate(init)
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.pc.close().await;
    }

    pub fn key_frame(&self) {
        self.want_key.store(true, Ordering::SeqCst);
    }
}

/// Le numéro de charge d'un codec dans nos offres (le navigateur répond avec les mêmes).
fn payload_type(mime: &str) -> u8 {
    if mime.eq_ignore_ascii_case(MIME_TYPE_H264) {
        102
    } else if mime.eq_ignore_ascii_case(MIME_TYPE_VP8) {
        96
    } else {
        PT_AUDIO
    }
}

/// Ce que webrtc-rs exige d'un paquet écrit dans une piste locale : son SSRC et le numéro de
/// charge négocié (sinon il le refuse : « RTPSender created with no ssrcs »).
#[derive(Clone, Copy)]
pub struct Out {
    ssrc: u32,
    pt: u8,
}

impl Out {
    pub async fn of(track: &TrackLocalStaticRTP) -> Out {
        let c = track.codings().await;
        let c = c.first();
        Out {
            ssrc: c.and_then(|c| c.rtp_coding_parameters.ssrc).unwrap_or(0),
            pt: c
                .map(|c| payload_type(&c.codec.mime_type))
                .unwrap_or(PT_AUDIO),
        }
    }

    pub async fn write(
        &self,
        track: &TrackLocalStaticRTP,
        mut p: rtp::packet::Packet,
    ) -> Result<(), String> {
        p.header.ssrc = self.ssrc;
        p.header.payload_type = self.pt;
        p.header.extension = false;
        p.header.extensions.clear();
        track.write_rtp(p).await.map_err(|e| e.to_string())
    }
}

/// Le RTP d'un ffmpeg (sur `sock`) vers une piste locale, jusqu'à `stop`.
pub async fn pump(
    sock: tokio::net::UdpSocket,
    track: Arc<TrackLocalStaticRTP>,
    stop: Arc<AtomicBool>,
) {
    let out = Out::of(&track).await;
    let mut buf = vec![0u8; 2048];
    while !stop.load(Ordering::Relaxed) {
        let r = tokio::time::timeout(Duration::from_millis(500), sock.recv_from(&mut buf)).await;
        let Ok(Ok((n, _))) = r else { continue };
        let mut b = BytesMut::from(&buf[..n]);
        if let Ok(p) = rtp::packet::Packet::unmarshal(&mut b) {
            let _ = out.write(&track, p).await;
        }
    }
}

/// Un port libre dans la plage réglée pour un lien (UDP, et TCP s'il le faut).
pub fn free_port(ip: std::net::IpAddr, min: u16, max: u16, tcp: bool) -> u16 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let span = (max.saturating_sub(min) as u64) + 1;
    for _ in 0..span {
        let p = min + (NEXT.fetch_add(1, Ordering::Relaxed) % span) as u16;
        if std::net::UdpSocket::bind((ip, p)).is_ok()
            && (!tcp || std::net::TcpListener::bind((ip, p)).is_ok())
        {
            return p;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_candidates() {
        let c = "candidate:1 1 udp 2130706431 10.0.0.5 40002 typ host generation 0";
        assert_eq!(
            announce(c, "203.0.113.7"),
            "candidate:1 1 udp 2130706431 203.0.113.7 40002 typ host generation 0"
        );
        assert_eq!(announce(c, ""), c);
        let r = "candidate:2 1 udp 16777215 10.0.0.5 50000 typ relay raddr 0.0.0.0 rport 0";
        assert_eq!(announce(r, "203.0.113.7"), r);
        let t = "candidate:3 1 tcp 1671430143 10.0.0.5 40002 typ host tcptype passive";
        assert!(announce(t, "203.0.113.7").contains("203.0.113.7 40002"));
    }
}
