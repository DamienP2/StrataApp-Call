// Essai Playwright du parcours complet par un vrai Core, Call hors démo (lancé par le Core, avec
// MXL) : Réglages › Call › Canaux (quatre canaux, un retour vidéo choisi parmi les sources du Core,
// le son « Intégré »), puis un invité sans compte entre par le relais du Core, fait son test, la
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

  // Réglages › Call › Canaux : quatre cartes, des choix tirés des sources du Core.
  const set = await regie.newPage();
  watch(set, 'réglages');
  await set.goto(CORE + '/reglages/applis/call/canaux');
  await set.waitForSelector('text="Call 4"');
  await set.waitForTimeout(500);
  const card = (n) => set.locator('.st-card, section, div').filter({ has: set.locator(`text="Call ${n}"`) }).filter({ hasText: 'Retour vidéo' }).last();
  const dd = (n, label) => card(n).locator('label, .st-field, div').filter({ hasText: new RegExp('^' + label, 'i') }).locator('.st-dd-btn').first();
  for (const n of [1, 2, 3, 4]) ok((await dd(n, 'Retour vidéo').count()) === 1 && (await dd(n, 'Retour son').count()) === 1, `Call ${n} : retour vidéo et retour son`);
  await dd(1, 'Retour vidéo').click();
  const videos = await set.locator('.st-dd-list [data-i]').allInnerTexts();
  ok(videos.includes(SOURCE) && new Set(videos).size === videos.length, `retour vidéo : ${videos.join(', ')}`);
  await set.locator('.st-dd-list [data-i]', { hasText: SOURCE }).first().click();
  await dd(1, 'Retour son').click();
  const sounds = await set.locator('.st-dd-list [data-i]').allInnerTexts();
  ok(sounds[0] === 'Intégré' && sounds.length > 1, `retour son : ${sounds.join(', ')}`);
  await set.locator('.st-dd-list [data-i]').first().click();
  await set.screenshot({ path: `${OUT}/place-reglages.png`, fullPage: true });
  const save = set.locator('button', { hasText: 'Enregistrer et appliquer' });
  if ((await save.getAttribute('tabindex')) !== '-1') {
    await save.click();
    await set.waitForTimeout(1500);
  }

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
  await r.screenshot({ path: `${OUT}/place-regie.png` });
  await p.screenshot({ path: `${OUT}/place-invite.png` });
  await api('POST', '/api/channels/1/hang').catch(() => {});
  console.log('erreurs console :', errs.length ? errs : 'aucune');
  await b.close();
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
