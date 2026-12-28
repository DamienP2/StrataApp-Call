// Ce que dit le serveur à la régie (`/api/ws`, `t: "state"`).
export type Check = 'todo' | 'ok' | 'warn' | 'fail';
export type Fmt = '16:9' | '9:16';
export type Tally = 'off' | 'pvw' | 'pgm';
export type Kind = 'direct' | 'off';

export interface Tests {
  cam: Check;
  mic: Check;
  spk: Check;
  net: Check;
}

export interface Equipment {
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

export interface DeviceInfo {
  id: string;
  label: string;
}

export interface Guest {
  id: string;
  name: string;
  kind: Kind;
  show: string;
  device: string;
  phone: boolean;
  tests: Tests;
  ready: boolean;
  stats: { kbps: number; rtt: number; loss: number; w: number; h: number };
  net: Check;
  portrait: boolean;
  cam: boolean;
  mic: boolean;
  asking: string[];
  eq: Equipment;
  caps: { cams: DeviceInfo[]; mics: DeviceInfo[]; zoom: [number, number, number] | null; exposure: [number, number, number] | null; torch: boolean };
  since: number;
  auto: number | null;
  fmt: Fmt;
  linked: boolean;
  /** Sa page ne répond plus depuis cet instant : sa place l'attend. */
  away?: number | null;
  snap: boolean;
}

/** Le poste qui commande un canal. */
export interface Hand {
  id: string;
  name: string;
}

export interface Channel {
  hand: Hand | null;
  n: number;
  guest: Guest | null;
  fmt: Fmt;
  gain: number;
  mute: boolean;
  tally: Tally;
  output: string;
  ret: string | null;
  retAudio: string | null;
  /** Les clés des sources reliées ('' : aucune). */
  retKey: string;
  soundKey: string;
  mxKey: string;
  /** La source de l'entrée « Matrice » ('' : aucune) ; null : intercom intégré. */
  mx: string | null;
  awaited: string | null;
  live: boolean;
  retLive: boolean;
  /** Ce qui ne marche pas sur ce canal, en clair. */
  issues?: string[];
  /** Les compteurs de la sortie du canal, depuis le lancement. */
  fluidity?: Fluidity;
}

export interface Fluidity {
  late: number;
  repeated: number;
  skipped: number;
  holes: number;
  underruns: number;
  audioLate: number;
  audioHoles: number;
  realtime: boolean;
}

export type InviteState = 'created' | 'scheduled' | 'sent' | 'active' | 'test' | 'ready' | 'connected' | 'expired' | 'revoked';

export interface Invite {
  id: string;
  name: string;
  role: string;
  email: string;
  kind: Kind;
  show: string;
  air: number | null;
  target: number;
  fmt: Fmt;
  created: number;
  by: string;
  ext: string;
  sendAt: number | null;
  opens: number;
  closes: number;
  revoked: number | null;
  mailed: number | null;
  mailError: string | null;
  seen: number | null;
  state: InviteState;
  tests: Tests | null;
  channel: number | null;
  link?: string;
}

export interface Recording {
  id: string;
  guest: string;
  show: string;
  by: string;
  mixed: boolean;
  start: number;
  secs: number;
  bytes: number;
  send: string | null;
}

export interface State {
  t: 'state';
  mode: 'matrix' | 'builtin';
  demo: boolean;
  mail: boolean;
  linkHours: number;
  openDefault: string;
  closeDefault: string;
  access: { base: string; via: 'gate' | 'url' | 'public' | 'core' | 'guess'; port: number | null; warning: string | null; info?: string | null };
  public: { what: string; error: string | null }[];
  channels: Channel[];
  waiting: Guest[];
  off: { guests: Guest[]; current: string | null; joined: boolean; rec: { since: number; mixed: boolean } | null };
  invites: Invite[];
  recordings: Recording[];
  now: number;
}

export interface Me {
  user: { id: string; name: string; display: string; admin: boolean; lang: string; theme: string };
  /** Un droit par geste (`strata-app.toml`). */
  rights: Record<'access' | 'place' | 'hang' | 'device' | 'equipment' | 'return' | 'talk' | 'invite' | 'inviteEdit' | 'contacts' | 'off' | 'offListen' | 'offDelete', boolean>;
  /** Les entrées et les canaux de ce poste (Core › Postes) ; null : tout. */
  inputs: string[] | null;
  outputs: string[] | null;
  /** Les canaux qu'il prépare ; null : tous. */
  prep: string[] | null;
  /** Ce poste, pour savoir s'il a la main. */
  hand: string | null;
  version: string;
  server: string;
  demo: boolean;
  cockpit: string | null;
}
