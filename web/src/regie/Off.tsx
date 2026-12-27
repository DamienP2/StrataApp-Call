// L'Off : une visio entre le journaliste et un invité, enregistrée (mixée ou en pistes séparées).
// Le journaliste rejoint par WebRTC avec le serveur, qui mélange et enregistre.
import { useEffect, useRef, useState } from 'react';
import { Mic, MicOff, PhoneOff, Play, Plus, Trash2, Upload, Video, VideoOff } from 'lucide-react';
import { Modal, confirmDialog, toast } from '@strata/ui';
import { api, dur, when } from './api';
import { Seg } from './Channels';
import { onMessage, send } from './live';
import type { Me, Recording, State } from './types';

type Tab = 'talk' | 'recs';

export function Off({ s, me, onInvite }: { s: State; me: Me; onInvite: () => void }) {
  const may = me.rights;
  const [tab, setTab] = useState<Tab>(may.off ? 'talk' : 'recs');
  const [pick, setPick] = useState<string | null>(null);
  const [mixed, setMixed] = useState<'Mixé' | 'Pistes séparées'>('Mixé');
  const [mic, setMic] = useState(true);
  const [cam, setCam] = useState(true);
  const [busy, setBusy] = useState(false);
  const [playing, setPlaying] = useState<Recording | null>(null);
  const [, tick] = useState(0);
  const pc = useRef<RTCPeerConnection | null>(null);
  const local = useRef<MediaStream | null>(null);
  const remote = useRef<HTMLVideoElement>(null);
  const self = useRef<HTMLVideoElement>(null);

  const guests = s.off.guests;
  const current = guests.find((g) => g.id === (s.off.current ?? pick)) ?? guests[0] ?? null;
  const rec = s.off.rec;

  // Le chrono du REC.
  useEffect(() => {
    if (!rec) return;
    const t = setInterval(() => tick((x) => x + 1), 500);
    return () => clearInterval(t);
  }, [rec]);

  // La signalisation de l'Off arrive par le WebSocket de la régie.
  useEffect(
    () =>
      onMessage(async (m) => {
        if (m.t === 'off-offer') {
          const p = new RTCPeerConnection({ iceServers: [] });
          pc.current?.close();
          pc.current = p;
          const remoteStream = new MediaStream();
          p.ontrack = (e) => {
            remoteStream.addTrack(e.track);
            if (remote.current) remote.current.srcObject = remoteStream;
          };
          p.onicecandidate = (e) => send({ t: 'off-ice', c: e.candidate ? e.candidate.toJSON() : null });
          await p.setRemoteDescription({ type: 'offer', sdp: String(m.sdp) });
          for (const t of p.getTransceivers()) {
            const kind = t.receiver.track.kind;
            const tr = kind === 'video' ? local.current?.getVideoTracks()[0] : local.current?.getAudioTracks()[0];
            t.direction = 'sendrecv';
            await t.sender.replaceTrack(tr ?? null);
          }
          await p.setLocalDescription(await p.createAnswer());
          send({ t: 'off-answer', sdp: p.localDescription!.sdp });
          setBusy(false);
        } else if (m.t === 'off-ice') {
          if (m.c) await pc.current?.addIceCandidate(m.c as RTCIceCandidateInit).catch(() => {});
        } else if (m.t === 'off-error') {
          setBusy(false);
          toast(String(m.error), 'error');
        }
      }),
    [],
  );

  useEffect(
    () => () => {
      pc.current?.close();
      local.current?.getTracks().forEach((t) => t.stop());
      send({ t: 'off-leave' });
    },
    [],
  );

  async function join() {
    if (!current) return;
    setBusy(true);
    try {
      if (!local.current) {
        local.current = await navigator.mediaDevices.getUserMedia({
          video: { width: { ideal: 1280 }, height: { ideal: 720 } },
          audio: { echoCancellation: true, noiseSuppression: true },
        });
      }
      if (self.current) self.current.srcObject = local.current;
      send({ t: 'off-join', guest: current.id });
    } catch {
      setBusy(false);
      toast('Caméra ou micro refusé', 'error');
    }
  }

  function leave() {
    send({ t: 'off-leave' });
    pc.current?.close();
    pc.current = null;
    local.current?.getTracks().forEach((t) => t.stop());
    local.current = null;
  }

  useEffect(() => {
    if (self.current && local.current && self.current.srcObject !== local.current) self.current.srcObject = local.current;
  });

  const toggle = (k: 'mic' | 'cam') => {
    const on = k === 'mic' ? !mic : !cam;
    (k === 'mic' ? local.current?.getAudioTracks() : local.current?.getVideoTracks())?.forEach((t) => (t.enabled = on));
    if (k === 'mic') setMic(on);
    else setCam(on);
  };

  const record = (on: boolean) => api('POST', '/api/off/rec', { on, mixed: mixed === 'Mixé' }).catch((e: Error) => toast(e.message, 'error'));
  const secs = rec ? Math.max(0, Math.floor((Date.now() - rec.since) / 1000)) : 0;
  const joined = s.off.joined && !!pc.current;

  const list = (
    <div className="cl-recs">
      {s.recordings.map((r) => (
        <div key={r.id} className="cl-rec">
          <b className="cl-ell">{r.guest}</b>
          <span className="cl-mono cl-t2">{dur(r.secs)}</span>
          <span className="cl-muted cl-small cl-ell">
            {when(r.start)} · {r.mixed ? 'Mixé' : 'Pistes séparées'}
          </span>
          <span className="cl-recb">
            <button type="button" className="st-btn small" title="Lire" disabled={!may.offListen} onClick={() => setPlaying(r)}>
              <Play size={14} />
            </button>
            <button
              type="button"
              className="st-btn small"
              title="Envoyer"
              disabled={!may.offListen || r.send === 'queued' || r.send === 'running' || r.send === 'done'}
              onClick={() => api('POST', `/api/recordings/${r.id}/send`).catch((e: Error) => toast(e.message, 'error'))}
            >
              <Upload size={14} />
              {r.send === 'done' ? 'Envoyé' : r.send === 'error' ? 'Erreur' : r.send ? '…' : ''}
            </button>
            <button
              type="button"
              className="st-btn small"
              title="Supprimer"
              disabled={!may.offDelete}
              onClick={async () => {
                if (await confirmDialog({ title: 'Supprimer l\'enregistrement ?', confirm: 'Supprimer', danger: true }))
                  api('DELETE', `/api/recordings/${r.id}`).catch((e: Error) => toast(e.message, 'error'));
              }}
            >
              <Trash2 size={14} />
            </button>
          </span>
        </div>
      ))}
    </div>
  );

  return (
    <div className="cl-page">
      <div className="cl-bar">
        {guests.length > 1 && !joined ? (
          <select className="cl-sel cl-auto" value={current?.id ?? ''} onChange={(e) => setPick(e.target.value)}>
            {guests.map((g) => (
              <option key={g.id} value={g.id}>
                {g.name}
              </option>
            ))}
          </select>
        ) : (
          <b className="cl-big">{current?.name ?? ''}</b>
        )}
        {current?.show && <span className="cl-muted">{current.show}</span>}
        <span className="cl-sp" />
        {may.invite && may.off && (
          <button type="button" className="st-btn primary" onClick={onInvite}>
            <Plus size={15} />
            Invitation
          </button>
        )}
      </div>
      {tab === 'talk' ? (
        <div className="cl-off">
          <div className="cl-offl">
            <div className="cl-offv">
              {joined && !s.demo ? <video ref={remote} autoPlay playsInline /> : current ? <GuestStill id={current.id} cam={current.cam} /> : null}
              {rec && <span className="cl-tl pgm cl-recst">● REC {dur(secs).slice(3)}</span>}
              {joined && (
                <div className="cl-selfv">
                  <video ref={self} autoPlay playsInline muted />
                </div>
              )}
              {!current && <div className="cl-empty">Aucun invité</div>}
            </div>
            <div className="cl-ctl">
              {joined ? (
                <>
                  <button type="button" className={`cl-cb ${mic ? '' : 'off'}`} title="Micro" onClick={() => toggle('mic')}>
                    {mic ? <Mic /> : <MicOff />}
                  </button>
                  <button type="button" className={`cl-cb ${cam ? '' : 'off'}`} title="Caméra" onClick={() => toggle('cam')}>
                    {cam ? <Video /> : <VideoOff />}
                  </button>
                  <button type="button" className={`cl-cb recb ${rec ? 'on' : ''}`} onClick={() => void record(!rec)}>
                    <i />
                    <span>REC</span>
                  </button>
                  <Seg value={rec ? (rec.mixed ? 'Mixé' : 'Pistes séparées') : mixed} options={['Mixé', 'Pistes séparées']} disabled={!!rec} onChange={setMixed} />
                  <button type="button" className="cl-cb end" title="Quitter" onClick={leave}>
                    <PhoneOff />
                  </button>
                </>
              ) : (
                <button type="button" className="st-btn primary cl-join" disabled={!current || busy} onClick={() => void join()}>
                  <Video size={16} />
                  Rejoindre
                </button>
              )}
            </div>
          </div>
          <aside className="cl-rp">
            <div className="cl-qh">
              Enregistrements <span className="cl-tag">{s.recordings.length}</span>
            </div>
            {list}
          </aside>
        </div>
      ) : (
        <div className="cl-scroll">{list}</div>
      )}
      <div className="cl-tabs">
        {may.off && (
          <button type="button" className={tab === 'talk' ? 'on' : ''} onClick={() => setTab('talk')}>
            Entretien <small>{guests.length}</small>
          </button>
        )}
        <button type="button" className={tab === 'recs' ? 'on' : ''} onClick={() => setTab('recs')}>
          Enregistrements <small>{s.recordings.length}</small>
        </button>
      </div>
      {playing && (
        <Modal title={playing.guest} wide onClose={() => setPlaying(null)}>
          <video className="cl-player" src={`/api/recordings/${playing.id}/file`} controls autoPlay />
        </Modal>
      )}
    </div>
  );
}

function GuestStill({ id, cam }: { id: string; cam: boolean }) {
  const [k, setK] = useState(0);
  useEffect(() => {
    const t = setInterval(() => setK((x) => x + 1), 3000);
    return () => clearInterval(t);
  }, []);
  if (!cam) return <div className="cl-camoff big"><VideoOff /></div>;
  return <img className="cl-still" src={`/api/guests/${id}/snap?k=${k}`} alt="" />;
}
