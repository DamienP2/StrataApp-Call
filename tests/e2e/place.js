// Essai Playwright du parcours complet par un vrai Core, Call hors démo (lancé par le Core, avec
// MXL) : le retour du canal 1 relié par l'API du Routage (une source du Core avec image, le son de
// l'image), puis un invité sans compte entre par le relais du Core, fait son test, la
// régie le glisse sur le canal 1 : son image arrive, le retour (image et son) part vers lui, et
// ce qui manque se lit sur le canal. Une source du Core avec image doit exister (une mire suffit).
//   CORE=https://127.0.0.1 APP=https://127.0.0.1:18107 CORE_USER=… CORE_PASS=… SOURCE="Mire 1" node place.js <captures>
const { chromium } = require('playwright');
const { passTest } = require('./visit.js');
const OUT = process.argv[2];
const CORE = process.env.CORE || 'http://127.0.0.1:8080';
const APP = process.env.APP || 'http://127.0.0.1:18107';
const SOURCE = process.env.SOURCE || 'Mire 1';
const UA = 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1';
const ok = (c, m) => {
  if (!c) throw new Error(m);
  console.log('ok :', m);
};
(async () => {
  const b = await chromium.launch({ args: ['--use-fake-ui-for-media-stream', '--use-fake-device-for-media-stream', '--autoplay-policy=no-user-gesture-required', '--ignore-certificate-errors'] });
  const errs = [];
  const watch = (p, tag) => {
    p.on('console', (m) => m.type() === 'error' && errs.push(`${tag}: ${m.text()}`));
    p.on('pageerror', (e) => errs.push(`${tag} PAGEERR ${e.message}`));
  };
  const regie = await b.newContext({ viewport: { width: 1440, height: 1000 }, locale: 'fr-FR', ignoreHTTPSErrors: true });
  const login = await regie.request.post(CORE + '/api/auth/login', { data: { username: process.env.CORE_USER, password: process.env.CORE_PASS }, headers: { origin: CORE } });
  ok(login.ok(), 'connexion au Core');

  // Le retour du canal 1, relié comme dans le Routage du Core : l'image sur SOURCE, le son de l'image.
  const core = async (m, p, data) => {
    const x = await regie.request.fetch(CORE + p, { method: m, data, headers: { origin: CORE } });
    ok(x.ok(), `${m} ${p} : ${x.status()}`);
    return x.status() === 204 ? null : x.json();
  };
  const ins = await core('GET', '/api/apps/call/inputs');
  const ids = ins.inputs.map((i) => i.id);
  ok(['1', 'a1', '4', 'a4'].every((i) => ids.includes(i)), `entrées : ${ids.join(', ')}`);
  // Le Routage : l'image, le N-1 et la sortie d'un canal vont ensemble (Core ≥ 0.5.204).
  // Le Core relit les canaux toutes les 10 s : au démarrage de Call, il ne les a pas encore.
  let card, own;
  for (let i = 0; i < 15 && !own; i++) {
    if (i) await new Promise((r) => setTimeout(r, 1000));
    card = (await core('GET', '/api/flows/graph')).nodes.find((n) => n.id === 'p:call');
    own = card.outputs.find((x) => x.kind === 'channel' && x.name === 'Call 1');
  }
  const of = (l, id) => `${l.find((x) => x.id === id)?.name}/${l.find((x) => x.id === id)?.group}`;
  ok(of(card.inputs, '1') === 'Call 1/1' && of(card.inputs, 'a1') === 'Call 1 N-1/1' && own?.group === '1', `groupe du canal 1 : ${of(card.inputs, '1')}, ${of(card.inputs, 'a1')}, sortie ${own?.group}`);
  const src = ins.sources.find((x) => x.label === SOURCE && x.video);
  ok(!!src, `source ${SOURCE}`);
  await core('PUT', '/api/apps/call/inputs/1', { source: src.key, force: true });
  await core('PUT', '/api/apps/call/inputs/a1', { source: '', force: true });

  // La régie.
  const r = await regie.newPage();
  // Les images en direct reçues, par case (0 à 3 l'invité, 4 à 7 le retour).
  await r.addInitScript(() => {
    window.__pics = Array(8).fill(0);
    const W = window.WebSocket;
    window.WebSocket = class extends W {
      constructor(u) {
        super(u);
        if (String(u).endsWith('/api/pictures')) this.addEventListener('message', (e) => window.__pics[new Uint8Array(e.data)[0]]++);
      }
    };
  });
  const perSecond = async () => {
    const a = await r.evaluate(() => [...window.__pics]);
    await r.waitForTimeout(4000);
    return (await r.evaluate(() => window.__pics)).map((x, i) => (x - a[i]) / 4);
  };
  watch(r, 'régie');
  await r.goto(APP + '/');
  await r.waitForSelector('.cl-ch');
  const api = async (m, p, body) =>
    r.evaluate(
      async ([m, p, body]) => {
        const x = await fetch(p, { method: m, headers: body ? { 'content-type': 'application/json' } : {}, body: body ? JSON.stringify(body) : undefined });
        const t = await x.text();
        if (!x.ok) throw new Error(t);
        return t ? JSON.parse(t) : null;
      },
      [m, p, body],
    );
  let st = await api('GET', '/api/state');
  console.log('accès :', JSON.stringify(st.access));
  ok(st.access.via !== 'core' || !st.access.warning || !/indisponible/.test(st.access.warning), 'par le Core : pas d\'avertissement d\'erreur');
  const gone = await api('POST', '/api/place', { guest: 'personne', ch: 1 }).catch((e) => e.message.split('\n')[0].replace(/^.*Error: /, ''));
  ok(/plus connecté/.test(gone), `placer un invité parti : « ${gone} »`);
  await api('POST', '/api/channels/1/hang').catch(() => {});
  const inv = await api('POST', '/api/invites', { name: 'Léa Garnier', show: 'Essai', target: 0, fmt: '16:9', opens: 'now', closes: '120', send: 'none' });

  // Le retour du canal 4, libre, choisi sur son canal : le lien du Routage, son image en direct.
  await core('PUT', '/api/apps/call/inputs/4', { source: '', force: true });
  await r.waitForTimeout(1500);
  const free = r.locator('.cl-ch').nth(3);
  await free.locator('.cl-drop').first().click();
  await r.locator('.st-dd-opt', { hasText: SOURCE }).first().click();
  await r.waitForTimeout(3000);
  const linked = (await core('GET', '/api/apps/call/inputs')).inputs.find((i) => i.id === '4').source;
  ok(linked === src.key, `source choisie sur le canal 4 : ${linked} dans le Routage`);
  let fps = await perSecond();
  ok(fps[7] > 15, `retour du canal libre en direct (${fps[7]} images/s)`);

  // L'invité, sans compte.
  const phone = await b.newContext({ viewport: { width: 844, height: 390 }, isMobile: true, hasTouch: true, userAgent: UA, locale: 'fr-FR', ignoreHTTPSErrors: true });
  await phone.addInitScript(() => {
    const O = window.RTCPeerConnection;
    window.__pcs = [];
    window.RTCPeerConnection = function (...a) {
      const pc = new O(...a);
      window.__pcs.push(pc);
      return pc;
    };
    window.RTCPeerConnection.prototype = O.prototype;
  });
  const p = await phone.newPage();
  watch(p, 'invité');
  await p.goto(inv.link);
  await p.waitForSelector('text=Bonjour Léa');
  await p.click('text=Commencer');
  await passTest(p);
  await r.waitForSelector('.cl-wc:has-text("Léa")');

  // Glissé sur le canal 1.
  await r.locator('.cl-wc', { hasText: 'Léa' }).dragTo(r.locator('.cl-ch').nth(0));
  let c;
  for (let i = 0; i < 20; i++) {
    await r.waitForTimeout(1000);
    c = (await api('GET', '/api/state')).channels[0];
    if (c.guest && c.live && c.retLive) break;
  }
  ok(c.guest && c.guest.name === 'Léa Garnier', 'canal 1 : Léa');
  ok(c.live, 'image de l\'invité reçue et décodée');
  ok(c.retLive, 'retour image en marche');
  console.log('à voir sur le canal :', JSON.stringify(c.issues));
  await p.waitForTimeout(3000);
  fps = await perSecond();
  ok(fps[0] > 8 && fps[4] > 8, `en direct, images/s : invité ${fps[0]}, son retour ${fps[4]}, retour du canal libre ${fps[7]}`);
  await r.screenshot({ path: `${OUT}/p-canaux.png` });
  const inb = await p.evaluate(async () => {
    const pc = window.__pcs[window.__pcs.length - 1];
    const out = {};
    (await pc.getStats()).forEach((x) => {
      if (x.type === 'inbound-rtp') out[x.kind] = { bytes: x.bytesReceived, frames: x.framesDecoded, energy: x.totalAudioEnergy };
    });
    return out;
  });
  ok(inb.video && inb.video.frames > 0, `l'invité voit le retour (${inb.video && inb.video.frames} images)`);
  ok(inb.audio && inb.audio.bytes > 0, `l'invité entend le retour (${inb.audio && inb.audio.bytes} octets)`);
  // L'invité recharge sa page : il reste sur le canal, sans refaire le test, image et retour reviennent.
  const was = c.guest.id;
  await p.reload();
  await p.waitForSelector('.g-stage', { timeout: 10000 });
  const t0 = Date.now();
  await p.waitForSelector('.g-link-lost', { state: 'detached', timeout: 15000 });
  await r.waitForTimeout(3000);
  for (let i = 0; i < 30; i++) {
    c = (await api('GET', '/api/state')).channels[0];
    if (c.guest && c.guest.linked && c.live && c.retLive) break;
    await r.waitForTimeout(500);
  }
  ok(c.guest && c.guest.id === was && c.live && c.retLive, `page rechargée : même canal, image et retour (${((Date.now() - t0) / 1000).toFixed(1)} s)`);
  const again = await p.evaluate(async () => {
    const n = async () => {
      let v = 0;
      (await window.__pcs[window.__pcs.length - 1].getStats()).forEach((x) => {
        if (x.type === 'inbound-rtp' && x.kind === 'video') v = x.framesDecoded || 0;
      });
      return v;
    };
    const a = await n();
    await new Promise((f) => setTimeout(f, 2000));
    return (await n()) - a;
  });
  ok(again > 20, `le retour avance après le rechargement (${again} images en 2 s)`);
  const pre = async () => r.evaluate(async () => (await (await fetch('/api/channels/1/preview')).blob()).size);
  ok((await pre()) > 500, 'aperçu du canal');
  await r.screenshot({ path: `${OUT}/place-regie.png` });
  await p.screenshot({ path: `${OUT}/place-invite.png` });
  await api('POST', '/api/channels/1/hang').catch(() => {});
  console.log('erreurs console :', errs.length ? errs : 'aucune');
  await b.close();
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
