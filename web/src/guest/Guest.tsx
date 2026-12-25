// La page de l'invité : sans compte, sans rien installer, pour quelqu'un qui n'est pas technicien.
// Bienvenue → Caméra → Micro → Son → Réseau → (Tournez votre téléphone) → C'est prêt → le retour
// en plein écran. Un seul bouton ensuite : Quitter. La régie pilote le reste (équipement, caméra et
// micro avec l'accord de l'invité).
import { useEffect, useRef, useState } from 'react';

type Check = 'ok' | 'warn' | 'fail';
type Fmt = '16:9' | '9:16';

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
  kept?: { tests: Record<Exclude<Step, 'hello' | 'live'>, 'todo' | Check>; eq: Eq; cam: boolean; mic: boolean } | null;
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

type Step = 'hello' | 'cam' | 'mic' | 'spk' | 'net' | 'live';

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

/** L'étape où il en était : la première pas encore passée. */
function stepOf(kept: Welcome['kept']): Step {
  const t = kept?.tests;
  if (!t) return 'cam';
  const passed = (c: string) => c === 'ok' || c === 'warn';
  return !passed(t.cam) ? 'cam' : !passed(t.mic) ? 'mic' : !passed(t.spk) ? 'spk' : t.net === 'todo' ? 'net' : 'live';
}

function hm(ms: number): string {
  const d = new Date(ms);
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}

function first(name: string): string {
  return name.trim().split(/\s+/)[0] ?? '';
}

const OK = (
  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.6" strokeLinecap="round" strokeLinejoin="round">
    <path d="M20 6 9 17l-5-5" />
  </svg>
);
const SPK = (
  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
    <path d="M3 11v3a1 1 0 0 0 1 1h3l5 4V6L7 10H4a1 1 0 0 0-1 1ZM16 9a5 5 0 0 1 0 6M19 6a9 9 0 0 1 0 12" />
  </svg>
);
const TALK = (
  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
    <path d="M3 18v-6a9 9 0 0 1 18 0v6" />
    <path d="M21 19a2 2 0 0 1-2 2h-1v-6h3ZM3 19a2 2 0 0 0 2 2h1v-6H3Z" />
  </svg>
);
const PHONE = (
  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
    <rect x="5" y="2" width="14" height="20" rx="2" />
    <path d="M12 18h.01" />
  </svg>
);

/** La musique du test du son : quelques accords doux, en boucle. */
function music(ctx: AudioContext): () => void {
  const out = ctx.createGain();
  out.gain.value = 0.18;
  out.connect(ctx.destination);
  const chords = [
    [261.6, 329.6, 392.0],
    [220.0, 261.6, 329.6],
    [174.6, 220.0, 261.6],
    [196.0, 246.9, 293.7],
  ];
  let i = 0;
  let stop = false;
  const play = () => {
    if (stop) return;
    const t = ctx.currentTime;
    chords[i % chords.length].forEach((f, k) => {
      const o = ctx.createOscillator();
      const g = ctx.createGain();
      o.type = k === 0 ? 'triangle' : 'sine';
      o.frequency.value = f;
      g.gain.setValueAtTime(0, t + k * 0.12);
      g.gain.linearRampToValueAtTime(0.5, t + k * 0.12 + 0.05);
      g.gain.exponentialRampToValueAtTime(0.001, t + 1.1);
      o.connect(g).connect(out);
      o.start(t + k * 0.12);
      o.stop(t + 1.2);
    });
    i++;
  };
  play();
  const timer = setInterval(play, 1000);
  return () => {
    stop = true;
    clearInterval(timer);
    out.disconnect();
  };
}

export function Guest() {
  const [w, setW] = useState<Welcome | null>(null);
  const [end, setEnd] = useState<{ why: string; opens?: number } | null>(null);
  const [step, setStep] = useState<Step>('hello');
  const [view, setView] = useState<View | null>(null);
  const [checks, setChecks] = useState<Record<string, Check>>({});
  const [level, setLevel] = useState(0);
  const [heard, setHeard] = useState(false);
  const [net, setNet] = useState<Check | null>(null);
  const [linked, setLinked] = useState(false);
  const [portrait, setPortrait] = useState(() => matchMedia('(orientation: portrait)').matches);
  const [ask, setAsk] = useState<string | null>(null);
  const [camOn, setCamOn] = useState(true);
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
    local.current?.getTracks().forEach((t) => t.stop());
    pc.current?.close();
    pc.current = null;
  }

  async function media(): Promise<MediaStream> {
    const q = eq.current;
    const big = q.quality === '1080p';
    const s = await navigator.mediaDevices.getUserMedia({
      video: {
        deviceId: q.camId ? { exact: q.camId } : undefined,
        facingMode: q.camId ? undefined : 'user',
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
    const range = (k: string) => {
      const r = c[k] as { min: number; max: number; step: number } | undefined;
      return r && typeof r === 'object' ? [r.min, r.max, r.step || 0.1] : null;
    };
    send({
      t: 'caps',
      caps: {
        cams: devs.filter((d) => d.kind === 'videoinput').map((d, i) => ({ id: d.deviceId, label: d.label || `Caméra ${i + 1}` })),
        mics: devs.filter((d) => d.kind === 'audioinput').map((d, i) => ({ id: d.deviceId, label: d.label || `Micro ${i + 1}` })),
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
      setCamOn(cam);
      const at = stepOf(kept);
      if (kept) setChecks(Object.fromEntries(Object.entries(kept.tests).filter(([, v]) => v !== 'todo')) as Record<string, Check>);
      setStep(at);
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

  function check(k: string, v: Check) {
    setChecks((c) => ({ ...c, [k]: v }));
    send({ t: 'check', k, v });
  }

  // Le micro : il parle, c'est bon.
  useEffect(() => {
    if (step !== 'mic' || !local.current || !actx.current) return;
    const an = actx.current.createAnalyser();
    an.fftSize = 1024;
    const src = actx.current.createMediaStreamSource(new MediaStream(local.current.getAudioTracks()));
    src.connect(an);
    const buf = new Float32Array(an.fftSize);
    let spoken = 0;
    const timer = setInterval(() => {
      an.getFloatTimeDomainData(buf);
      let p = 0;
      for (const x of buf) p = Math.max(p, Math.abs(x));
      const db = 20 * Math.log10(p + 1e-6);
      setLevel(Math.max(0, Math.min(1, (db + 60) / 60)));
      if (db > -35) spoken++;
      if (spoken === 6) check('mic', 'ok');
    }, 100);
    return () => {
      clearInterval(timer);
      src.disconnect();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [step]);

  // Le son : la musique joue pendant la question.
  useEffect(() => {
    if (step !== 'spk' || !actx.current) return;
    void actx.current.resume();
    return music(actx.current);
  }, [step]);

  // Le réseau : mesuré sur le lien lui-même.
  useEffect(() => {
    if (step !== 'net') return;
    let gone = false;
    const measure = async () => {
      const t0 = Date.now();
      while (!gone && pc.current?.connectionState !== 'connected') {
        if (Date.now() - t0 > 20000) {
          setNet('fail');
          check('net', 'fail');
          return;
        }
        await new Promise((r) => setTimeout(r, 300));
      }
      const s1 = await stats();
      await new Promise((r) => setTimeout(r, 4000));
      const s2 = await stats();
      if (gone || !s1 || !s2) return;
      // Le débit monte doucement au départ : l'estimation du lien (quand le navigateur la donne)
      // compte autant que ce qui est déjà parti.
      const kbps = Math.max(((s2.bytes - s1.bytes) * 8) / (s2.at - s1.at), s2.bwe);
      const q: Check = s2.loss > 10 || s2.rtt > 600 || kbps < 250 ? 'fail' : s2.loss > 2 || s2.rtt > 250 || kbps < 800 ? 'warn' : 'ok';
      setNet(q);
      check('net', q === 'fail' ? 'warn' : q);
    };
    void measure();
    return () => {
      gone = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [step]);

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
    else micOnRef.current = on;
    send({ t: 'state', [k]: on });
  }

  function consent(ok: boolean) {
    const k = ask;
    setAsk(null);
    if (!k) return;
    if (ok) setDevice(k, true);
    send({ t: 'consent', k, ok });
  }

  async function applyEq(n: Eq) {
    const old = eq.current;
    eq.current = n;
    const s = local.current;
    if (!s) return;
    try {
      const reacquire = n.camId !== old.camId || n.micId !== old.micId || n.quality !== old.quality || n.aec !== old.aec || n.ns !== old.ns;
      if (reacquire) {
        const camWas = s.getVideoTracks()[0]?.enabled ?? true;
        const micWas = s.getAudioTracks()[0]?.enabled ?? true;
        s.getTracks().forEach((t) => t.stop());
        const fresh = await media();
        fresh.getVideoTracks().forEach((t) => (t.enabled = camWas));
        fresh.getAudioTracks().forEach((t) => (t.enabled = micWas));
        local.current = fresh;
        sentAudio.current = processedAudio(fresh);
        sentAudio.current.enabled = micWas;
        for (const sd of pc.current?.getSenders() ?? []) {
          const kind = sd.track?.kind;
          if (kind === 'video') await sd.replaceTrack(fresh.getVideoTracks()[0]);
          if (kind === 'audio') await sd.replaceTrack(sentAudio.current);
        }
        if (selfVideo.current) selfVideo.current.srcObject = fresh;
        if (pipVideo.current) pipVideo.current.srcObject = fresh;
      }
      if (gainNode.current) gainNode.current.gain.value = n.gain;
      const v = local.current?.getVideoTracks()[0];
      const adv: Record<string, unknown> = {};
      if (n.zoom !== null) adv.zoom = n.zoom;
      if (n.exposure !== null) {
        adv.exposureMode = 'continuous';
        adv.exposureCompensation = n.exposure;
      }
      adv.torch = n.torch;
      await v?.applyConstraints({ advanced: [adv as MediaTrackConstraintSet] }).catch(() => {});
      void caps();
      send({ t: 'state', eq: n });
    } catch {
      /* l'appareil refuse : rien de plus */
    }
  }

  // ---------- Affichage ----------
  if (end) return <Ended why={end.why} opens={end.opens} />;
  if (!w) return <div className="g-blank" />;
  if (resuming && step === 'hello')
    return (
      <div className="g-screen">
        <div className="g-col g-center-all">
          <div className="g-spin" />
        </div>
      </div>
    );

  const fmt = view?.fmt ?? w.fmt;
  const wrongWay = w.phone && (fmt === '16:9' ? portrait : !portrait);
  const steps: Step[] = ['cam', 'mic', 'spk', 'net'];
  const prog = (k: number) => (
    <div className="g-prog">
      {steps.map((s, i) => (
        <i key={s} className={i <= k ? 'on' : ''} />
      ))}
    </div>
  );

  if (step === 'hello') {
    return (
      <div className="g-screen">
        <div className="g-col g-between">
          <div className="g-col">
            <img src="./favicon.svg" width={52} height={52} alt="" />
            <h1>Bonjour {first(w.name)}</h1>
            <p>
              {w.show ? (
                <>
                  <b>{w.show}</b>
                  {w.air ? ` · ${hm(w.air)}` : ''}
                </>
              ) : null}
            </p>
            <p className="g-muted">Caméra, micro, son : une minute.</p>
          </div>
          <div className="g-col">
            {error && <p className="g-err">{error}</p>}
            <p className="g-muted g-small">Avec des écouteurs, c'est mieux.</p>
            <button className="g-big primary" onClick={() => void start()}>
              {w.kept ? 'Reprendre' : 'Commencer'}
            </button>
          </div>
        </div>
      </div>
    );
  }

  const live = step === 'live';
  return (
    <div className={`g-screen ${live ? 'g-live' : ''}`}>
      {step === 'cam' && (
        <div className="g-col g-fill">
          {prog(0)}
          <h2>Vous voyez-vous&nbsp;?</h2>
          <div className="g-preview">
            <video ref={selfVideo} autoPlay playsInline muted className="g-mirror" />
          </div>
          <div className="g-two">
            <button className="g-big ghost" onClick={() => check('cam', 'fail')}>
              Non
            </button>
            <button
              className="g-big primary"
              onClick={() => {
                check('cam', 'ok');
                setStep('mic');
              }}
            >
              Oui
            </button>
          </div>
          {checks.cam === 'fail' && <p className="g-err">Vérifiez que rien ne cache la caméra.</p>}
        </div>
      )}
      {step === 'mic' && (
        <div className="g-col g-fill">
          {prog(1)}
          <h2>Dites quelques mots</h2>
          <div className="g-center">
            <div className={`g-okc ${checks.mic === 'ok' ? '' : 'dim'}`}>{OK}</div>
            <div className="g-meter">
              <i style={{ width: `${level * 100}%` }} />
            </div>
          </div>
          <button className="g-big primary" disabled={checks.mic !== 'ok'} onClick={() => setStep('spk')}>
            Continuer
          </button>
        </div>
      )}
      {step === 'spk' && (
        <div className="g-col g-fill">
          {prog(2)}
          <h2>Entendez-vous la musique&nbsp;?</h2>
          <div className="g-center">
            <div className="g-okc accent">{SPK}</div>
            {heard && <p className="g-err">Montez le son.</p>}
          </div>
          <div className="g-two">
            <button className="g-big ghost" onClick={() => setHeard(true)}>
              Non
            </button>
            <button
              className="g-big primary"
              onClick={() => {
                check('spk', 'ok');
                setStep('net');
              }}
            >
              Oui
            </button>
          </div>
        </div>
      )}
      {step === 'net' && (
        <div className="g-col g-fill">
          {prog(3)}
          <h2>Connexion</h2>
          <div className="g-center">
            {net === null ? (
              <div className="g-spin" />
            ) : (
              <>
                <div className={`g-okc ${net === 'ok' ? '' : net === 'warn' ? 'warn' : 'bad'}`}>{net === 'fail' ? '!' : OK}</div>
                <p className="g-big-text">{net === 'ok' ? 'Très bonne' : net === 'warn' ? 'Correcte' : 'Faible'}</p>
              </>
            )}
          </div>
          <button className="g-big primary" disabled={net === null} onClick={() => setStep('live')}>
            Continuer
          </button>
        </div>
      )}
      {live && (
        <div className="g-stage">
          <video ref={retVideo} autoPlay playsInline className={`g-ret ${hasReturn && (view?.ret ?? false) ? '' : 'none'}`} />
          {!(hasReturn && view?.ret) && view?.place !== 'wait' && (w.demo && view?.place === 'ch' ? <img className="g-ret" src="./demo.svg" alt="" /> : <div className="g-ret-empty" />)}
          {view?.tally === 'pgm' && <div className="g-onair">● ANTENNE</div>}
          {view?.talk && (
            <div className="g-bubble">
              {TALK}La régie vous parle
            </div>
          )}
          {view?.rec && <span className="g-rec">● REC</span>}
          <div className={`g-pip ${view?.place === 'wait' ? 'big' : ''}`}>
            <video ref={pipVideo} autoPlay playsInline muted className="g-mirror" />
            {!camOn && <div className="g-camoff" />}
          </div>
          {view?.place === 'wait' || (view?.place === 'off' && !view.joined) || !view ? (
            <div className="g-ready">
              <div>
                <div className="g-ready-t">C'est prêt</div>
                <div className="g-muted">{w.kind === 'off' ? 'Le journaliste arrive.' : 'La régie va vous prendre.'}</div>
              </div>
              <span className="g-sp" />
              <button className="g-leave" onClick={() => leave()}>
                Quitter
              </button>
            </div>
          ) : (
            <button className="g-leave g-leave-top" onClick={() => leave()}>
              Quitter
            </button>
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
              {SPK}Activer le son
            </button>
          )}
          {!linked && <div className="g-link-lost" />}
        </div>
      )}
      {live && wrongWay && (
        <div className="g-rot">
          <div className={`g-rot-icon ${fmt === '9:16' ? 'back' : ''}`}>{PHONE}</div>
          <h2>Tournez votre téléphone</h2>
        </div>
      )}
      {ask && (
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
      )}
    </div>
  );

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
    <div className="g-screen">
      <div className="g-col g-center-all">
        <img src="./favicon.svg" width={52} height={52} alt="" />
        <h1>{t}</h1>
        {sub && <p className="g-muted">{sub}</p>}
      </div>
    </div>
  );
}
