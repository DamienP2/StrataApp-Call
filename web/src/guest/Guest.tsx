// La page de l'invité : sans compte, sans rien installer, pour quelqu'un qui n'est pas technicien.
// Bienvenue → le test, une chose par écran (caméra, micro, casque, connexion) → Rejoindre → (Tournez
// votre téléphone) → C'est prêt → le retour en plein écran, avec une barre : micro, caméra, volume
// du casque, raccrocher. La régie garde la main sur l'équipement.
import { useEffect, useRef, useState } from 'react';
import { Check as Tick, Headphones, Mic, MicOff, Phone, RefreshCw, Smartphone, Video, VideoOff, Volume2, Wifi } from 'lucide-react';
import { Orb, Pick, Top, Volume, Vu, canVolume, hm, music, peakDb, rate, type Check } from './parts';

type Fmt = '16:9' | '9:16';
type Test = 'cam' | 'mic' | 'spk' | 'net';

/** Les étapes du test, dans l'ordre. */
const STEPS = [
  { k: 'cam', name: 'Caméra', icon: Video },
  { k: 'mic', name: 'Micro', icon: Mic },
  { k: 'spk', name: 'Casque', icon: Headphones },
  { k: 'net', name: 'Connexion', icon: Wifi },
] as const;

interface Welcome {
  name: string;
  show: string;
  air: number | null;
  kind: 'direct' | 'off';
  fmt: Fmt;
  ice: RTCIceServer[];
  quality: '720p' | '1080p';
  phone: boolean;
  demo?: boolean;
  /** Il était déjà là (page rechargée, réseau perdu) : ses tests, ses réglages. */
  kept?: { tests: Record<Test, 'todo' | Check>; eq: Eq; cam: boolean; mic: boolean } | null;
}

interface View {
  place: 'wait' | 'ch' | 'off';
  ch: number | null;
  fmt: Fmt;
  tally: 'off' | 'pvw' | 'pgm';
  talk: boolean;
  rec: boolean;
  joined: boolean;
  ret: boolean;
  asking: string[];
}

interface Eq {
  camId: string;
  micId: string;
  quality: '720p' | '1080p';
  zoom: number | null;
  exposure: number | null;
  gain: number;
  torch: boolean;
  aec: boolean;
  ns: boolean;
}

type Step = 'hello' | Test | 'live';

interface Dev {
  id: string;
  label: string;
}

const token = decodeURIComponent(location.pathname.split('/j/')[1] ?? '').split('/')[0];

/** Cet onglet : gardé quand la page est rechargée, qui reprend alors sa session. */
const tab = (() => {
  try {
    const k = 'call.tab';
    const id = sessionStorage.getItem(k) ?? [...crypto.getRandomValues(new Uint8Array(16))].map((b) => b.toString(16).padStart(2, '0')).join('');
    sessionStorage.setItem(k, id);
    return id;
  } catch {
    return '';
  }
})();

const passed = (c?: string) => c === 'ok' || c === 'warn';

/** L'étape où il en était ; en direct s'il avait déjà rejoint (le réseau n'est annoncé qu'à ce moment). */
function stepOf(kept: Welcome['kept']): Step {
  const t = kept?.tests;
  if (!t) return 'cam';
  return STEPS.find(({ k }) => (k === 'net' ? t.net === 'todo' : !passed(t[k])))?.k ?? 'live';
}

/** Ses choix d'écoute, gardés sur son appareil. */
function kept(k: string): string | null {
  try {
    return localStorage.getItem(k);
  } catch {
    return null;
  }
}
function keep(k: string, v: string) {
  try {
    localStorage.setItem(k, v);
  } catch {
    /* navigation privée */
  }
}

type Sink = HTMLMediaElement & { sinkId?: string; setSinkId?: (id: string) => Promise<void> };

/** Le casque choisi et son volume, sur un lecteur. */
function listen(el: HTMLMediaElement | null, vol: number, out: string) {
  if (!el) return;
  if (canVolume && el.volume !== vol) el.volume = vol;
  const s = el as Sink;
  if (s.setSinkId && (s.sinkId ?? '') !== out) void s.setSinkId(out).catch(() => {});
}

function first(name: string): string {
  return name.trim().split(/\s+/)[0] ?? '';
}

export function Guest() {
  const [w, setW] = useState<Welcome | null>(null);
  const [end, setEnd] = useState<{ why: string; opens?: number } | null>(null);
  const [step, setStep] = useState<Step>('hello');
  const [view, setView] = useState<View | null>(null);
  const [checks, setChecks] = useState<Record<string, Check>>({});
  const [unheard, setUnheard] = useState(false);
  const [net, setNet] = useState<{ q: Check; kbps: number; rtt: number } | null>(null);
  const [devs, setDevs] = useState<{ cams: Dev[]; mics: Dev[]; outs: Dev[]; cam: string; mic: string; facing: string }>({ cams: [], mics: [], outs: [], cam: '', mic: '', facing: '' });
  const [vol, setVol] = useState(() => Math.max(0, Math.min(1, Number(kept('call.vol') ?? 0.7) || 0)));
  const [out, setOut] = useState(() => kept('call.out') ?? '');
  const [micAn, setMicAn] = useState<AnalyserNode | null>(null);
  const [tone, setTone] = useState<AnalyserNode | null>(null);
  /** Le flux de l'invité a changé (autre caméra, autre micro). */
  const [take, setTake] = useState(0);
  const [linked, setLinked] = useState(false);
  const [portrait, setPortrait] = useState(() => matchMedia('(orientation: portrait)').matches);
  const [ask, setAsk] = useState<string | null>(null);
  const [camOn, setCamOn] = useState(true);
  const [micOn, setMicOn] = useState(true);
  const [error, setError] = useState('');
  const [hasReturn, setHasReturn] = useState(false);
  const [resuming, setResuming] = useState(false);
  const [needTap, setNeedTap] = useState(false);

  const ws = useRef<WebSocket | null>(null);
  const pc = useRef<RTCPeerConnection | null>(null);
  const local = useRef<MediaStream | null>(null);
  const sentAudio = useRef<MediaStreamTrack | null>(null);
  const actx = useRef<AudioContext | null>(null);
  const gainNode = useRef<GainNode | null>(null);
  const remote = useRef<MediaStream>(new MediaStream());
  const selfVideo = useRef<HTMLVideoElement>(null);
  const pipVideo = useRef<HTMLVideoElement>(null);
  const retVideo = useRef<HTMLVideoElement>(null);
  const eq = useRef<Eq>({ camId: '', micId: '', quality: '1080p', zoom: null, exposure: null, gain: 1, torch: false, aec: true, ns: true });
  const pending = useRef<RTCIceCandidateInit[]>([]);
  const toneEl = useRef<HTMLAudioElement | null>(null);
  const toneStop = useRef<(() => void) | null>(null);
  const applying = useRef<Promise<void>>(Promise.resolve());

  const send = (v: unknown) => {
    if (ws.current?.readyState === WebSocket.OPEN) ws.current.send(JSON.stringify(v));
  };

  // La signalisation.
  useEffect(() => {
    let gone = false;
    let retry: ReturnType<typeof setTimeout> | undefined;
    const open = () => {
      const s = new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/j/api/ws?t=${encodeURIComponent(token)}&tab=${tab}`);
      ws.current = s;
      s.onmessage = (e) => void onMessage(JSON.parse(e.data as string));
      s.onclose = () => {
        if (!gone && !endRef.current) retry = setTimeout(open, 2000);
      };
    };
    open();
    return () => {
      gone = true;
      clearTimeout(retry);
      ws.current?.close();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const endRef = useRef<{ why: string } | null>(null);
  useEffect(() => {
    endRef.current = end;
    // Pas encore ouvert : on revient tout seul à l'heure.
    if (end?.why === 'early' && end.opens) {
      const t = setTimeout(() => location.reload(), Math.max(5000, end.opens - Date.now() + 2000));
      return () => clearTimeout(t);
    }
  }, [end]);

  async function onMessage(m: Record<string, unknown>) {
    switch (m.t) {
      case 'welcome':
        welcomed(m as unknown as Welcome);
        break;
      case 'end':
        setEnd({ why: String(m.why), opens: (m.opens as number) ?? undefined });
        stopAll();
        break;
      case 'offer':
        await answer(String(m.sdp));
        break;
      case 'ice':
        if (pc.current?.remoteDescription) await pc.current.addIceCandidate(m.c as RTCIceCandidateInit).catch(() => {});
        else pending.current.push(m.c as RTCIceCandidateInit);
        break;
      case 'view':
        setView(m as unknown as View);
        if (Array.isArray(m.asking) && (m.asking as string[]).length) setAsk((m.asking as string[])[0]);
        break;
      case 'ask':
        setAsk(String(m.k));
        break;
      case 'off':
        setDevice(String(m.k), false);
        break;
      case 'eq':
        await applyEq(m.eq as Eq);
        break;
    }
  }

  function welcomed(n: Welcome) {
    setW(n);
    wRef.current = n;
    if (n.kept) eq.current = n.kept.eq;
    else eq.current.quality = n.quality ?? '1080p';
    if (local.current) {
      // Seule la signalisation était perdue : le lien média qui tient encore reste.
      if (!n.kept) for (const [k, v] of Object.entries(checksRef.current)) send({ t: 'check', k, v });
      if (!n.kept || pc.current?.connectionState !== 'connected') send({ t: 'rtc' });
      void caps();
      send({ t: 'state', cam: camOnRef.current, mic: micOnRef.current, eq: eq.current });
    } else if (n.kept) {
      // La page a été rechargée : on reprend où on en était.
      setResuming(true);
      void start().finally(() => setResuming(false));
    }
  }

  function stopAll() {
    stopTone();
    local.current?.getTracks().forEach((t) => t.stop());
    pc.current?.close();
    pc.current = null;
  }

  async function media(facing?: 'user' | 'environment'): Promise<MediaStream> {
    const q = eq.current;
    const big = q.quality === '1080p';
    const s = await navigator.mediaDevices.getUserMedia({
      video: {
        deviceId: q.camId && !facing ? { exact: q.camId } : undefined,
        facingMode: facing ?? (q.camId ? undefined : 'user'),
        width: { ideal: big ? 1920 : 1280 },
        height: { ideal: big ? 1080 : 720 },
        frameRate: { ideal: 25, max: 30 },
      },
      audio: { deviceId: q.micId ? { exact: q.micId } : undefined, echoCancellation: q.aec, noiseSuppression: q.ns, autoGainControl: true },
    });
    return s;
  }

  /** Le micro passe par un gain (réglé par la régie) avant de partir. */
  function processedAudio(s: MediaStream): MediaStreamTrack {
    const c = actx.current!;
    const src = c.createMediaStreamSource(new MediaStream(s.getAudioTracks()));
    const g = c.createGain();
    g.gain.value = eq.current.gain;
    const dst = c.createMediaStreamDestination();
    src.connect(g).connect(dst);
    gainNode.current = g;
    return dst.stream.getAudioTracks()[0];
  }

  async function caps() {
    const devs = await navigator.mediaDevices.enumerateDevices();
    const v = local.current?.getVideoTracks()[0];
    const c = (v?.getCapabilities?.() ?? {}) as Record<string, { min: number; max: number; step: number } | boolean | undefined>;
    const list = (kind: MediaDeviceKind, name: string) => devs.filter((d) => d.kind === kind && d.deviceId).map((d, i) => ({ id: d.deviceId, label: d.label || `${name} ${i + 1}` }));
    const cams = list('videoinput', 'Caméra');
    const mics = list('audioinput', 'Micro').filter((d) => d.id !== 'communications');
    const set = v?.getSettings();
    setDevs({
      cams,
      mics,
      outs: list('audiooutput', 'Casque').filter((d) => d.id !== 'communications'),
      cam: set?.deviceId ?? '',
      mic: local.current?.getAudioTracks()[0]?.getSettings().deviceId ?? '',
      facing: set?.facingMode ?? '',
    });
    const range = (k: string) => {
      const r = c[k] as { min: number; max: number; step: number } | undefined;
      return r && typeof r === 'object' ? [r.min, r.max, r.step || 0.1] : null;
    };
    send({
      t: 'caps',
      caps: {
        cams,
        mics,
        zoom: range('zoom'),
        exposure: range('exposureCompensation'),
        torch: !!c.torch,
      },
    });
  }

  async function start() {
    setError('');
    // Hors HTTPS (sauf sur cette machine), le navigateur refuse la caméra.
    if (!window.isSecureContext || !navigator.mediaDevices) {
      setError('Ce lien doit être ouvert en https:// pour la caméra.');
      return;
    }
    try {
      const kept = wRef.current?.kept;
      actx.current ??= new AudioContext();
      const s = await media().catch((e: unknown) => {
        // L'appareil choisi n'est plus là : celui par défaut.
        if (!eq.current.camId && !eq.current.micId) throw e;
        eq.current = { ...eq.current, camId: '', micId: '' };
        return media();
      });
      local.current = s;
      if (selfVideo.current) selfVideo.current.srcObject = s;
      const processed = processedAudio(s);
      // Page rechargée : tant que l'invité n'a rien touché, le navigateur garde le son traité muet ;
      // le micro part alors tel quel.
      sentAudio.current = (await awake(actx.current)) ? processed : s.getAudioTracks()[0];
      if (sentAudio.current !== processed) onTouch(() => void swapAudio(processed));
      const cam = kept?.cam ?? true;
      const mic = kept?.mic ?? true;
      s.getVideoTracks().forEach((t) => (t.enabled = cam));
      [...s.getAudioTracks(), processed].forEach((t) => (t.enabled = mic));
      micOnRef.current = mic;
      setMicOn(mic);
      setCamOn(cam);
      setTake((n) => n + 1);
      if (kept) setChecks(Object.fromEntries(Object.entries(kept.tests).filter(([, v]) => v !== 'todo')) as Record<string, Check>);
      setStep(stepOf(kept));
      send({ t: 'rtc' });
      void caps();
      send({ t: 'state', cam, mic, eq: eq.current });
    } catch {
      setError('Autorisez la caméra et le micro.');
    }
  }

  /** Le son de la page est-il permis ? (Pas avant un geste, après un rechargement.) */
  async function awake(c: AudioContext): Promise<boolean> {
    await Promise.race([c.resume().catch(() => {}), new Promise((r) => setTimeout(r, 400))]);
    return c.state === 'running';
  }

  /** Au premier geste de l'invité. */
  function onTouch(f: () => void) {
    addEventListener('pointerup', f, { once: true, capture: true });
  }

  async function swapAudio(processed: MediaStreamTrack) {
    if (!actx.current || !(await awake(actx.current)) || sentAudio.current?.readyState === 'ended') return;
    for (const sd of pc.current?.getSenders() ?? []) if (sd.track?.kind === 'audio') await sd.replaceTrack(processed);
    sentAudio.current = processed;
    processed.enabled = micOnRef.current;
  }

  /** Le retour, avec son son ; refusé par le navigateur avant un geste : muet, et un bouton. */
  function playReturn() {
    const v = retVideo.current;
    if (!v || !v.srcObject || !v.paused) return;
    v.muted = false;
    v.play().then(
      () => setNeedTap(false),
      (e: DOMException) => {
        if (e.name !== 'NotAllowedError') return;
        v.muted = true;
        setNeedTap(true);
        void v.play().catch(() => {});
      },
    );
  }

  async function answer(sdp: string) {
    pc.current?.close();
    const p = new RTCPeerConnection({ iceServers: w?.ice ?? wRef.current?.ice ?? [] });
    pc.current = p;
    remote.current = new MediaStream();
    p.ontrack = (e) => {
      remote.current.addTrack(e.track);
      if (retVideo.current) retVideo.current.srcObject = remote.current;
      if (e.track.kind === 'video') e.track.onunmute = () => setHasReturn(true);
    };
    p.onicecandidate = (e) => send({ t: 'ice', c: e.candidate ? e.candidate.toJSON() : null });
    p.onconnectionstatechange = () => setLinked(p.connectionState === 'connected');
    await p.setRemoteDescription({ type: 'offer', sdp });
    const v = local.current?.getVideoTracks()[0] ?? null;
    const a = sentAudio.current;
    for (const t of p.getTransceivers()) {
      const kind = t.receiver.track.kind;
      t.direction = 'sendrecv';
      await t.sender.replaceTrack(kind === 'video' ? v : a);
    }
    const ans = await p.createAnswer();
    await p.setLocalDescription(ans);
    send({ t: 'answer', sdp: p.localDescription!.sdp });
    for (const c of pending.current.splice(0)) await p.addIceCandidate(c).catch(() => {});
  }

  const wRef = useRef<Welcome | null>(null);
  const checksRef = useRef(checks);
  useEffect(() => {
    checksRef.current = checks;
  }, [checks]);

  function check(k: Test, v: Check) {
    if (checksRef.current[k] === v) return;
    checksRef.current = { ...checksRef.current, [k]: v };
    setChecks((c) => ({ ...c, [k]: v }));
    send({ t: 'check', k, v });
  }

  // Le vumètre du micro, pendant le test et en direct.
  useEffect(() => {
    if (!local.current || !actx.current) return;
    const an = actx.current.createAnalyser();
    an.fftSize = 1024;
    const src = actx.current.createMediaStreamSource(new MediaStream(local.current.getAudioTracks()));
    src.connect(an);
    setMicAn(an);
    return () => src.disconnect();
  }, [take]);

  // Le micro : il parle, c'est bon.
  useEffect(() => {
    if (step !== 'mic' || !micAn) return;
    const buf = new Float32Array(micAn.fftSize);
    let spoken = 0;
    const timer = setInterval(() => {
      if (peakDb(micAn, buf) > -35) spoken++;
      if (spoken === 6) check('mic', 'ok');
    }, 100);
    return () => clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [step, micAn]);

  // La caméra : son image arrive, c'est bon.
  useEffect(() => {
    if (step !== 'cam') return;
    const t0 = Date.now();
    const timer = setInterval(() => {
      const t = local.current?.getVideoTracks()[0];
      if (t?.readyState === 'live' && !t.muted && selfVideo.current?.videoWidth) check('cam', 'ok');
      else if (Date.now() - t0 > 6000) check('cam', 'fail');
    }, 300);
    return () => clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [step, take]);

  // Un casque branché ou retiré : la liste suit.
  useEffect(() => {
    if (step === 'hello') return;
    const f = () => void caps();
    navigator.mediaDevices.addEventListener('devicechange', f);
    return () => navigator.mediaDevices.removeEventListener('devicechange', f);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [step]);

  // Le réseau : mesuré sur le lien lui-même, dès le début du test : le résultat attend l'invité.
  const testing = step !== 'hello' && step !== 'live';
  useEffect(() => {
    if (!testing) return;
    let gone = false;
    const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
    const measure = async () => {
      let t0 = Date.now();
      while (!gone) {
        if (pc.current?.connectionState !== 'connected') {
          if (Date.now() - t0 > 20000) setNet({ q: 'fail', kbps: 0, rtt: 0 });
          await wait(300);
          continue;
        }
        t0 = Date.now();
        const s1 = await stats();
        await wait(4000);
        const s2 = await stats();
        if (gone || !s1 || !s2 || s2.bytes < s1.bytes) continue;
        // Le débit monte doucement au départ : l'estimation du lien (quand le navigateur la donne)
        // compte autant que ce qui est déjà parti.
        const kbps = Math.max(((s2.bytes - s1.bytes) * 8) / (s2.at - s1.at), s2.bwe);
        const q: Check = s2.loss > 10 || s2.rtt > 600 || kbps < 250 ? 'fail' : s2.loss > 2 || s2.rtt > 250 || kbps < 800 ? 'warn' : 'ok';
        setNet({ q, kbps, rtt: s2.rtt });
      }
    };
    void measure();
    return () => {
      gone = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [testing]);

  /** Le son d'essai, dans le casque choisi, à son volume. */
  function playTone() {
    const c = actx.current;
    if (!c) return;
    void c.resume();
    const an = c.createAnalyser();
    an.fftSize = 1024;
    const dst = c.createMediaStreamDestination();
    an.connect(dst);
    const el = new Audio();
    el.srcObject = dst.stream;
    listen(el, vol, out);
    void el.play().catch(() => {});
    toneEl.current = el;
    toneStop.current = music(c, an);
    setTone(an);
  }

  function stopTone() {
    toneStop.current?.();
    toneStop.current = null;
    toneEl.current?.pause();
    toneEl.current = null;
    setTone(null);
  }

  // Le casque : la musique joue pendant la question. Page rechargée : au premier geste.
  useEffect(() => {
    if (step !== 'spk' || !actx.current) return;
    let gone = false;
    playTone();
    void awake(actx.current).then((ok) => {
      if (ok || gone) return;
      onTouch(() => {
        if (gone) return;
        stopTone();
        playTone();
      });
    });
    return () => {
      gone = true;
      stopTone();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [step]);

  useEffect(() => {
    listen(toneEl.current, vol, out);
    listen(retVideo.current, vol, out);
  }, [vol, out, step]);

  function join() {
    // Annoncé en dernier : la régie ne le prend qu'une fois qu'il a rejoint.
    check('net', net?.q === 'ok' ? 'ok' : 'warn');
    setStep('live');
  }

  async function stats(): Promise<{ bytes: number; at: number; rtt: number; loss: number; w: number; h: number; bwe: number } | null> {
    const p = pc.current;
    if (!p) return null;
    const r = await p.getStats();
    let bytes = 0;
    let rtt = 0;
    let loss = 0;
    let w = 0;
    let h = 0;
    let bwe = 0;
    r.forEach((s: Record<string, unknown>) => {
      if (s.type === 'outbound-rtp') {
        bytes += (s.bytesSent as number) ?? 0;
        if (s.kind === 'video') {
          w = (s.frameWidth as number) ?? w;
          h = (s.frameHeight as number) ?? h;
        }
      }
      if (s.type === 'candidate-pair' && s.nominated) {
        if (s.currentRoundTripTime) rtt = (s.currentRoundTripTime as number) * 1000;
        if (s.availableOutgoingBitrate) bwe = (s.availableOutgoingBitrate as number) / 1000;
      }
      if (s.type === 'remote-inbound-rtp' && typeof s.fractionLost === 'number') loss = Math.max(loss, (s.fractionLost as number) * 100);
    });
    return { bytes, at: Date.now(), rtt, loss, w, h, bwe };
  }

  // Les mesures, et une vignette pour la régie, tant que l'invité est là.
  useEffect(() => {
    if (step === 'hello' || end) return;
    let last: Awaited<ReturnType<typeof stats>> = null;
    const timer = setInterval(async () => {
      const s = await stats();
      if (s && last) send({ t: 'stats', kbps: ((s.bytes - last.bytes) * 8) / (s.at - last.at), rtt: s.rtt, loss: s.loss, w: s.w, h: s.h });
      last = s;
      snap();
    }, 2500);
    return () => clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [step, end]);

  function snap() {
    const v = selfVideo.current ?? pipVideo.current;
    if (!v || !v.videoWidth || !camOnRef.current) return;
    const c = document.createElement('canvas');
    c.width = 320;
    c.height = Math.round((320 * v.videoHeight) / v.videoWidth);
    c.getContext('2d')!.drawImage(v, 0, 0, c.width, c.height);
    const jpg = c.toDataURL('image/jpeg', 0.6).split(',')[1];
    send({ t: 'snap', jpg });
  }

  const camOnRef = useRef(true);
  const micOnRef = useRef(true);
  useEffect(() => {
    camOnRef.current = camOn;
  }, [camOn]);

  // L'orientation.
  useEffect(() => {
    const mq = matchMedia('(orientation: portrait)');
    const f = () => {
      setPortrait(mq.matches);
      send({ t: 'orient', portrait: mq.matches });
    };
    mq.addEventListener('change', f);
    f();
    return () => mq.removeEventListener('change', f);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Les vidéos suivent l'étape.
  useEffect(() => {
    if (selfVideo.current && local.current && selfVideo.current.srcObject !== local.current) selfVideo.current.srcObject = local.current;
    if (pipVideo.current && local.current && pipVideo.current.srcObject !== local.current) pipVideo.current.srcObject = local.current;
    if (retVideo.current && retVideo.current.srcObject !== remote.current) retVideo.current.srcObject = remote.current;
    if (retVideo.current && linked && !needTap) playReturn();
  });

  function setDevice(k: string, on: boolean) {
    const tracks = k === 'cam' ? local.current?.getVideoTracks() : [...(local.current?.getAudioTracks() ?? []), ...(sentAudio.current ? [sentAudio.current] : [])];
    tracks?.forEach((t) => (t.enabled = on));
    if (k === 'cam') setCamOn(on);
    else {
      micOnRef.current = on;
      setMicOn(on);
    }
    send({ t: 'state', [k]: on });
  }

  function consent(ok: boolean) {
    const k = ask;
    setAsk(null);
    if (!k) return;
    if (ok) setDevice(k, true);
    send({ t: 'consent', k, ok });
  }

  /** Un changement à la fois : la régie et l'invité peuvent choisir en même temps. */
  function applyEq(n: Eq, facing?: 'user' | 'environment'): Promise<void> {
    applying.current = applying.current.then(() => doApply(n, facing)).catch(() => {});
    return applying.current;
  }

  async function doApply(n: Eq, facing?: 'user' | 'environment') {
    const old = eq.current;
    eq.current = n;
    const s = local.current;
    if (!s) return;
    if (facing || n.camId !== old.camId || n.micId !== old.micId || n.quality !== old.quality || n.aec !== old.aec || n.ns !== old.ns) {
      s.getTracks().forEach((t) => t.stop());
      const fresh = await media(facing)
        .catch(() => {
          // L'appareil refuse : celui d'avant.
          eq.current = old;
          return media();
        })
        .catch(() => {
          eq.current = { ...old, camId: '', micId: '' };
          return media();
        })
        .catch(() => null);
      if (!fresh) {
        check('cam', 'fail');
        return;
      }
      if (facing) eq.current = { ...eq.current, camId: fresh.getVideoTracks()[0]?.getSettings().deviceId ?? '' };
      fresh.getVideoTracks().forEach((t) => (t.enabled = camOnRef.current));
      fresh.getAudioTracks().forEach((t) => (t.enabled = micOnRef.current));
      local.current = fresh;
      const processed = processedAudio(fresh);
      processed.enabled = micOnRef.current;
      sentAudio.current = actx.current?.state === 'running' ? processed : fresh.getAudioTracks()[0];
      if (sentAudio.current !== processed) onTouch(() => void swapAudio(processed));
      for (const sd of pc.current?.getSenders() ?? []) {
        const kind = sd.track?.kind;
        if (kind === 'video') await sd.replaceTrack(fresh.getVideoTracks()[0]);
        if (kind === 'audio') await sd.replaceTrack(sentAudio.current);
      }
      if (selfVideo.current) selfVideo.current.srcObject = fresh;
      if (pipVideo.current) pipVideo.current.srcObject = fresh;
      setTake((k) => k + 1);
    }
    const e = eq.current;
    if (gainNode.current) gainNode.current.gain.value = e.gain;
    const v = local.current?.getVideoTracks()[0];
    const adv: Record<string, unknown> = {};
    if (e.zoom !== null) adv.zoom = e.zoom;
    if (e.exposure !== null) {
      adv.exposureMode = 'continuous';
      adv.exposureCompensation = e.exposure;
    }
    adv.torch = e.torch;
    await v?.applyConstraints({ advanced: [adv as MediaTrackConstraintSet] }).catch(() => {});
    void caps();
    send({ t: 'state', eq: e });
  }

  /** L'invité prend une autre caméra : les réglages de l'ancienne ne valent plus. */
  const pickCam = (camId: string, facing?: 'user' | 'environment') => void applyEq({ ...eq.current, camId, zoom: null, exposure: null, torch: false }, facing);

  /** L'autre côté du téléphone ; s'il ne dit pas lequel est lequel, la caméra suivante. */
  function flip() {
    if (devs.facing) pickCam('', devs.facing === 'environment' ? 'user' : 'environment');
    else pickCam(devs.cams[(devs.cams.findIndex((d) => d.id === devs.cam) + 1) % devs.cams.length].id);
  }

  function pickMic(micId: string) {
    // Un autre micro : à lui de se faire entendre.
    const { mic: _, ...rest } = checksRef.current;
    checksRef.current = rest;
    setChecks(rest);
    void applyEq({ ...eq.current, micId });
  }

  function pickOut(id: string) {
    keep('call.out', id);
    setOut(id);
  }

  function changeVol(v: number) {
    keep('call.vol', String(v));
    setVol(v);
  }

  // ---------- Affichage ----------
  if (end) return <Ended why={end.why} opens={end.opens} />;
  if (!w) return <div className="g-blank" />;
  if (resuming && step === 'hello')
    return (
      <div className="g-page">
        <div className="g-hello">
          <div className="g-spin" />
        </div>
      </div>
    );

  const fmt = view?.fmt ?? w.fmt;
  const wrongWay = w.phone && (fmt === '16:9' ? portrait : !portrait);
  const mirror = devs.facing === 'environment' ? '' : 'g-mirror';

  if (step === 'hello') {
    return (
      <div className="g-page">
        <Top show={w.show} air={w.air} name={w.name} />
        <div className="g-step">
          <div className="g-stage-in">
            <div className="g-hi">
              <span>
                <Video />
              </span>
              <span>
                <Mic />
              </span>
              <span>
                <Headphones />
              </span>
            </div>
            <h1>Bonjour {first(w.name)}</h1>
            {error && <p className="g-err">{error}</p>}
          </div>
          <div className="g-foot">
            <button className="g-big primary" onClick={() => void start()}>
              {w.kept ? 'Reprendre' : 'Commencer'}
            </button>
          </div>
        </div>
        {asking()}
      </div>
    );
  }

  if (step !== 'live') {
    const at = STEPS.findIndex((x) => x.k === step);
    const next = (to: Step) => (
      <button className="g-big primary" disabled={!passed(checks[step])} onClick={() => setStep(to)}>
        Continuer
      </button>
    );
    const title = {
      cam: checks.cam === 'fail' ? "Pas d'image" : 'Vous vous voyez\u00a0?',
      mic: 'Dites quelques mots',
      spk: unheard ? 'Montez le son' : 'Vous entendez la musique\u00a0?',
      net: !net ? 'Connexion' : net.q === 'ok' ? 'Connexion très bonne' : net.q === 'warn' ? 'Connexion correcte' : 'Connexion faible',
    }[step];
    return (
      <div className="g-page">
        <Top show={w.show} air={w.air} name={w.name} />
        <div className="g-step" data-step={step}>
          <nav className="g-steps">
            {STEPS.map(({ k, name, icon: Icon }, n) => {
              const done = k !== step && k !== 'net' && passed(checks[k]);
              // On peut revenir en arrière, et repartir jusqu'à la première étape pas encore validée.
              const open = STEPS.slice(0, n).every((x) => passed(checks[x.k]));
              return (
                <span key={k}>
                  {n > 0 && <i className={STEPS[n - 1].k !== step && passed(checks[STEPS[n - 1].k]) ? 'done' : ''} />}
                  <button className={n === at ? 'on' : done ? 'done' : ''} aria-label={name} aria-current={n === at ? 'step' : undefined} disabled={!open || n === at} onClick={() => setStep(k)}>
                    {done ? <Tick /> : <Icon />}
                  </button>
                </span>
              );
            })}
          </nav>
          <h1>{title}</h1>
          <div className="g-stage-in">
            {/* L'image reste ouverte aux autres étapes : la régie en reçoit une vignette. */}
            <div className={step === 'cam' ? 'g-view' : 'g-view off'}>
              <video ref={selfVideo} autoPlay playsInline muted className={mirror} />
              {step === 'cam' && w.phone && devs.cams.length > 1 && (
                <button className="g-flip" aria-label="Changer de caméra" onClick={flip}>
                  <RefreshCw />
                </button>
              )}
            </div>
            {step === 'cam' && <Pick icon={Video} label="Caméra" value={devs.cam} list={devs.cams} onPick={(id) => pickCam(id)} />}
            {step === 'mic' && (
              <>
                <Orb icon={Mic} an={micAn} tone={passed(checks.mic) ? 'ok' : ''} />
                <Pick icon={Mic} label="Micro" value={devs.mic} list={devs.mics} onPick={pickMic} />
              </>
            )}
            {step === 'spk' && (
              <>
                <Orb icon={Headphones} an={tone} gain={canVolume ? vol : 1} tone="accent" />
                {canVolume && (
                  <div className="g-volume">
                    <Volume value={vol} onChange={changeVol} />
                  </div>
                )}
                {!w.phone && 'setSinkId' in HTMLMediaElement.prototype && <Pick icon={Headphones} label="Casque" value={out || 'default'} list={devs.outs} onPick={pickOut} />}
              </>
            )}
            {step === 'net' && (
              <>
                {net ? <div className={`g-res ${net.q}`}>{net.q === 'ok' ? <Tick /> : '!'}</div> : <div className="g-spin" />}
                <div className="g-net">{net && net.kbps > 0 ? rate(net.kbps, net.rtt) : ' '}</div>
              </>
            )}
          </div>
          <div className="g-foot">
            {step === 'cam' && next('mic')}
            {step === 'mic' && next('spk')}
            {step === 'spk' && (
              <div className="g-two">
                <button className="g-big ghost" onClick={() => setUnheard(true)}>
                  Non
                </button>
                <button
                  className="g-big primary"
                  onClick={() => {
                    check('spk', 'ok');
                    setUnheard(false);
                    setStep('net');
                  }}
                >
                  Oui
                </button>
              </div>
            )}
            {step === 'net' && (
              <button className="g-big primary" disabled={!net || !passed(checks.cam) || !passed(checks.mic) || !passed(checks.spk)} onClick={join}>
                Rejoindre
              </button>
            )}
          </div>
        </div>
        {asking()}
      </div>
    );
  }

  const waiting = !view || view.place === 'wait' || (view.place === 'off' && !view.joined);
  return (
    <div className="g-stage">
      <video ref={retVideo} autoPlay playsInline className={`g-ret ${hasReturn && (view?.ret ?? false) ? '' : 'none'}`} />
      {!(hasReturn && view?.ret) && view?.place !== 'wait' && (w.demo && view?.place === 'ch' ? <img className="g-ret" src="./demo.svg" alt="" /> : <div className="g-ret-empty" />)}
      <div className={`g-pip ${view?.place === 'wait' ? 'big' : ''}`}>
        <video ref={pipVideo} autoPlay playsInline muted className={mirror} />
        {!camOn && <div className="g-camoff" />}
      </div>
      {waiting && (
        <div className="g-ready">
          <div className="g-ready-t">C'est prêt</div>
          <div>{w.kind === 'off' ? 'Le journaliste arrive.' : 'La régie va vous prendre.'}</div>
        </div>
      )}
      <div className="g-flags">
        {view?.tally === 'pgm' && <span className="g-onair">ANTENNE</span>}
        {view?.rec && <span className="g-onair">REC</span>}
      </div>
      {view?.talk && (
        <div className="g-bubble">
          <Headphones />
          La régie vous parle
        </div>
      )}
      {needTap && view?.ret && (
        <button
          className="g-sound"
          onClick={() => {
            const v = retVideo.current;
            if (v) v.muted = false;
            void v?.play().then(() => setNeedTap(false));
          }}
        >
          <Volume2 />
          Activer le son
        </button>
      )}
      <div className="g-bar">
        <button className={`g-c ${micOn ? '' : 'cut'}`} aria-label="Micro" aria-pressed={micOn} onClick={() => setDevice('mic', !micOn)}>
          {micOn ? <Mic /> : <MicOff />}
        </button>
        <Vu an={micOn ? micAn : null} />
        <button className={`g-c ${camOn ? '' : 'cut'}`} aria-label="Caméra" aria-pressed={camOn} onClick={() => setDevice('cam', !camOn)}>
          {camOn ? <Video /> : <VideoOff />}
        </button>
        <i className="g-sep" />
        {canVolume && (
          <>
            <Headphones className="g-hp" />
            <Volume value={vol} onChange={changeVol} />
            <i className="g-sep" />
          </>
        )}
        <button className="g-c end" aria-label="Raccrocher" onClick={leave}>
          <Phone />
        </button>
      </div>
      {!linked && <div className="g-link-lost" />}
      {wrongWay && (
        <div className="g-rot">
          <div className={`g-rot-icon ${fmt === '9:16' ? 'back' : ''}`}>
            <Smartphone />
          </div>
          <h2>Tournez votre téléphone</h2>
        </div>
      )}
      {asking()}
    </div>
  );

  function asking() {
    return (
      ask && (
        <div className="g-auth">
          <div>
            <div className="g-auth-t">{ask === 'cam' ? 'La régie veut allumer votre caméra' : 'La régie veut allumer votre micro'}</div>
            <div className="g-two-eq">
              <button className="g-big ghost" onClick={() => consent(false)}>
                Refuser
              </button>
              <button className="g-big primary" onClick={() => consent(true)}>
                Autoriser
              </button>
            </div>
          </div>
        </div>
      )
    );
  }

  function leave() {
    send({ t: 'bye' });
    setEnd({ why: 'bye' });
    stopAll();
  }
}

function Ended({ why, opens }: { why: string; opens?: number }) {
  const [t, sub] =
    why === 'early' && opens
      ? ['Lien pas encore actif', `Ouvre à ${hm(opens)}`]
      : why === 'expired'
        ? ['Lien expiré', '']
        : why === 'revoked'
          ? ['Lien annulé', '']
          : why === 'taken'
            ? ['Déjà ouvert ailleurs', '']
            : why === 'limited'
              ? ['Réessayez plus tard', '']
              : why === 'unknown'
                ? ['Lien invalide', '']
                : ['Merci', 'À bientôt'];
  return (
    <div className="g-page">
      <div className="g-hello">
        <img src="./favicon.svg" width={52} height={52} alt="" />
        <h1>{t}</h1>
        {sub && <p className="g-muted">{sub}</p>}
      </div>
    </div>
  );
}
