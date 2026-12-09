// Essai Playwright (Chromium) en démo : tests/e2e/demo.sh lancé à côté ; node relay.js.
// Le chemin de secours : le navigateur ne passe QUE par le relais TURN en TCP (port turnPort) ;
// `node relay.js tls` : TURN en TLS sur le port HTTPS (certificat de soi accepté pour l'essai).
const TLS = process.argv[2] === 'tls';
const { chromium } = require('playwright');
const R = 'http://127.0.0.1:8107';
const api = async (m, p, b) => {
  const r = await fetch(R + p, { method: m, headers: b ? { 'content-type': 'application/json' } : {}, body: b ? JSON.stringify(b) : undefined });
  const t = await r.text();
  if (!r.ok) throw new Error(`${m} ${p} ${r.status} ${t}`);
  return t ? JSON.parse(t) : null;
};
(async () => {
  const inv = await api('POST', '/api/invites', { name: 'Relais TCP', target: 0, opens: 'now', closes: '120', send: 'none' });
  const b = await chromium.launch({ args: [...(TLS ? ['--ignore-certificate-errors'] : []), '--use-fake-ui-for-media-stream', '--use-fake-device-for-media-stream'] });
  const ctx = await b.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1000, height: 700 } });
  await ctx.addInitScript((tls) => {
    const Orig = window.RTCPeerConnection;
    window.__ice = [];
    window.RTCPeerConnection = function (cfg) {
      const servers = (cfg?.iceServers ?? []).map((s) => ({ ...s, urls: [].concat(s.urls).filter((u) => (tls ? u.startsWith('turns:') : u.startsWith('turn:') && u.includes('transport=tcp'))) })).filter((s) => s.urls.length);
      window.__ice = servers;
      const pc = new Orig({ ...cfg, iceServers: servers, iceTransportPolicy: 'relay' });
      window.__pc = pc;
      return pc;
    };
    window.RTCPeerConnection.prototype = Orig.prototype;
  }, TLS);
  const p = await ctx.newPage();
  await p.goto(inv.link);
  await p.click('text=Commencer');
  await p.click('button:has-text("Oui")');
  await p.waitForSelector('button:has-text("Continuer"):not([disabled])', { timeout: 20000 });
  await p.click('button:has-text("Continuer")');
  await p.click('button:has-text("Oui")');
  await p.waitForSelector('button:has-text("Continuer"):not([disabled])', { timeout: 40000 });
  const info = await p.evaluate(async () => {
    const r = await window.__pc.getStats();
    let pair = null;
    const cands = {};
    r.forEach((s) => {
      if (s.type === 'local-candidate' || s.type === 'remote-candidate') cands[s.id] = s;
    });
    r.forEach((s) => {
      if (s.type === 'candidate-pair' && s.nominated && s.state === 'succeeded') pair = s;
    });
    const l = pair && cands[pair.localCandidateId];
    return { servers: window.__ice, state: window.__pc.connectionState, local: l && `${l.candidateType} ${l.relayProtocol ?? ''} ${l.protocol}`, sent: pair && pair.bytesSent, recv: pair && pair.bytesReceived };
  });
  console.log('relais :', JSON.stringify(info));
  console.log('réseau :', await p.locator('.g-big-text').innerText());
  await b.close();
})().catch((e) => { console.error(e); process.exit(1); });
