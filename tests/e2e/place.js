// Essai Playwright du parcours complet par un vrai Core, Call hors démo (lancé par le Core, avec
// MXL) : le retour du canal 1 relié par l'API du Routage (une source du Core avec image, le son de
// l'image), puis un invité sans compte entre par le relais du Core, fait son test, la
// régie le glisse sur le canal 1 : son image arrive, le retour (image et son) part vers lui, et
// ce qui manque se lit sur le canal. Une source du Core avec image doit exister (une mire suffit).
//   CORE=https://127.0.0.1 APP=https://127.0.0.1:18107 CORE_USER=… CORE_PASS=… SOURCE="Mire 1" node place.js <captures>
const { chromium } = require('playwright');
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
  const src = ins.sources.find((x) => x.label === SOURCE && x.video);
  ok(!!src, `source ${SOURCE}`);
  await core('PUT', '/api/apps/call/inputs/1', { source: src.key, force: true });
  await core('PUT', '/api/apps/call/inputs/a1', { source: '', force: true });

  // La régie.
  const r = await regie.newPage();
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
  await p.waitForSelector('text=/Vous voyez-vous/');
  await p.click('button:has-text("Oui")');
  await p.waitForSelector('button:has-text("Continuer"):not([disabled])', { timeout: 20000 });
  await p.click('button:has-text("Continuer")');
  await p.waitForSelector('text=/Entendez-vous la musique/');
  await p.click('button:has-text("Oui")');
  await p.waitForSelector('button:has-text("Continuer"):not([disabled])', { timeout: 30000 });
  await p.click('button:has-text("Continuer")');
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
