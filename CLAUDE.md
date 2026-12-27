# Strata Call : notes pour le développement

Plugin « Strata Call » (id `call`, port 8107, icône `phone`) : des invités en visio pour
l'antenne, façon Quicklink StudioEdge. Contrat des plugins : `docs/APPLIS.md` du Core.
Interface et textes en français ; textes au strict minimum, bordures neutres seulement ; on dit
« plugin ». Aucun réglage dans l'interface du plugin : tout ce qui est configuration est décrit
par `GET /strata/settings` (`src/strata.rs`) et affiché par le Core (Réglages › Call).

## Architecture

```
navigateur invité ──HTTPS/WSS 443──► écouteur PUBLIC (public.rs) ── page /j/<jeton>, /j/api/ws
        │  └─ TURN UDP/TCP 3478, TURN-TLS 443 (turn.rs, même port que HTTPS : 1er octet 0x00/0x01)
        └──── média SRTP UDP/TCP 40000–40099 ──► webrtc-rs (rtc.rs) ── RTP ──► ffmpeg (media.rs)
                                                                                 │
régie (navigateur, derrière le Core) ──► écouteur INTERNE (STRATA_APP_BIND)      ▼
   /api/*, /api/ws, /strata/*, /api/ext/*                    MXL call/<n> (image), call/<n>/audio
                                                             └─► destination du Core « Call n »
```

**Flux : les liens du Routage du Core.** Call ne garde aucun choix à lui. La page Canaux montre et
change la source de ses entrées (droit `call.return`) par le Core : `GET /api/sources` lit
`/api/apps/call/inputs`, `POST /api/sources/<entrée>` y fait un `PUT` (Core ≥ 0.5.203, `X-Strata-App`
depuis la machine), et le Core le dit à Call (`PUT /strata/inputs/<entrée>`) : le même lien que dans
le Routage, les mêmes refus (boucle). Les destinations : seulement dans le Routage. Entrées (`/strata/inputs`) : `<n>` (image du retour), `a<n>` (son du retour) et, en
mode Matrice, `mx` (la matrice ; chaque canal y entend sa voie `mx_rx_ch`). Sorties
(`/strata/outputs`) : les canaux `1`…`4` et, en mode Matrice, `mx` (`call/matrix/audio` : le
micro de chaque invité sur sa voie `mx_tx_ch`, mélangés s'ils partagent une voie ; autant de
voies que la dernière réglée, ou que le flux ST 2110 son relié). Seuls les numéros de voie restent dans Réglages › Call › Intercom.

- **Deux écouteurs.** L'interne (`STRATA_APP_BIND`, 127.0.0.1:8107 par défaut) : la régie, le
  Core, l'API interne. Le public (`publicBind`:`httpsPort`, HTTPS obligatoire) : seulement la page
  des invités, leur signalisation et le relais TURN. Aucune route publique vers la régie, le Core,
  les flux. Le routeur public (`public::router`) n'a que `/j/api/ws` et `/j/{*rest}`.
- **Par le Core aussi.** La fiche déclare `[relay] public = ["/j/"]` et l'écouteur interne sert
  les mêmes routes (`public::guest_routes`, même garde) : un invité entre sans compte Strata par
  `call.<serveur>/j/<jeton>` ou `<serveur>:18107/j/<jeton>`. Tout le reste (`/`, `/api/*`,
  `/strata/*`) reste derrière la session du Core ; `/j/index.html` rend la page invité, jamais la
  régie. Le WebSocket `/j/api/ws` passe le relais (même origine : le contrôle `other_site` du
  Core l'accepte ; pas de cookie sur un chemin public). Le média reste direct (UDP/TCP + TURN 3478).
- **IP de l'invité** (`public::client_ip`) : celle de la connexion ; si elle vient de 127.0.0.1
  (le Core), la dernière adresse non locale de `X-Forwarded-For`. Nom et schéma vus par le
  navigateur : `X-Forwarded-Host`/`-Proto` du Core (CSP `ws://` ou `wss://`, HSTS en HTTPS seulement).
- **Adresse des liens** (`public::choose`) : `publicUrl` ; sinon l'écouteur public s'il tourne
  avec un certificat reconnu ; sinon le relais du Core en HTTPS ; sinon l'écouteur public
  auto-signé ; sinon le relais du Core en clair. Jamais un port où le Core demande une connexion.
  L'adresse du relais du Core est apprise de `X-Forwarded-Host`/`-Proto` des requêtes de la
  régie à `/api/me` (venues de 127.0.0.1 avec `X-Strata-Cockpit`), un nom préféré à une IP,
  gardée dans `relay-base.txt`.
- **Écouteur public indisponible** (port pris, pas les droits) : Call continue ; il essaie
  `httpsFallback` (8443 par défaut, 0 : aucun). L'état (`app.public_https` : port effectif,
  certificat reconnu) est dans l'état de la régie (`access {base, via, port, warning, info}`,
  `public::notice`) et dans Réglages › Call › Côté public. Passer par le Core est normal (en local
  surtout) : `info` discrète (« Invités par le Core »), sans pastille. `warning` (pastille) seulement
  pour un vrai problème : aucun accès, certificat auto-signé, liens sans HTTPS vers une autre
  machine que celle-ci (la caméra exige HTTPS). Les serveurs ICE ne donnent `turns:` que sur le
  port HTTPS qui tourne.
- **Média : webrtc-rs + ffmpeg**, comme Air (pas de GStreamer : aucun autre plugin ne l'utilise,
  et la chaîne existante est MXL + ffmpeg). webrtc-rs (0.21) ne fait que le transport (ICE,
  DTLS, SRTP) ; le RTP arrivé (H.264/VP8, Opus) part vers des ffmpeg qui décodent en UYVY 1080p
  (cadré selon 16:9 | 9:16) et float32 48 kHz ; `engine.rs` écrit les flux MXL `call/<n>` et
  `call/<n>/audio`, que `outputs.rs` donne à la destination du Core (mécanisme `[outputs]`).
  Le retour : la source vidéo réglée (MXL) codée en H.264 basse latence + le son du retour
  (intégré ou une source séparée) mixé avec l'intercom, en Opus. Tout RTP écrit dans une piste
  locale (retour, relais Off) passe par `rtc::Out` : SSRC de la piste et numéro de charge de nos
  offres (H.264 102, VP8 96, Opus 111), sinon webrtc-rs le jette (« RTPSender created with no
  ssrcs »).
- **Cadence (Core ≥ 0.5.153).** Tout est posé à son instant sur l'heure de MXL, jamais « écrire
  puis dormir » : l'image N dans le grain N (`strata_mxl::Pacer::wait` puis `write_uyvy_at`,
  `engine::run_video`), le son par blocs de 10 ms à la suite (`pace::AudioPace` puis `write_at`,
  `engine::run_audio` ; un retard ≤ 200 ms est rattrapé d'un coup, au-delà on repart de maintenant
  et le trou est écrit en silence). Ce qui vient de l'invité passe par ses réserves de gigue
  (`jitter`) : deux images d'avance au plus (la plus ancienne à chaque top, sinon la précédente
  répétée : jamais un grain vide), 60 ms de son (dérive rattrapée un échantillon par bloc, coupure
  et rafale en fondu). Les fils de cadence (`call-audio`, `call<n>-video`) passent en `SCHED_FIFO`
  à `STRATA_RT_PRIORITY` (`rt`, sans effet si le Core ne la donne pas ou si c'est refusé) ; ils
  n'interrogent jamais le Core (le fil `call-plan` le fait pour eux). Compteurs dans l'état de la
  régie, `channels[].fluidity` : `late`, `holes` (image), `repeated`, `skipped`, `underruns`
  (invité), `audioLate`, `audioHoles`, `realtime` ; la carte du canal montre « Sortie » quand il y
  a des trous, des retards ou des coupures de son.
- **Images en direct** (`pictures.rs`, `/api/pictures`, un WebSocket par page) : l'invité (cases
  0 à 3) et le retour (4 à 7) de chaque canal, JPEG de 640 de large à chaque image (≈ 3 ms de
  calcul), un fil par case, rien quand aucune page visible ne regarde. La page répond à chaque
  image : 16 en route au plus, une page lente en saute. Le retour d'un canal libre est lu par
  `call-retours-libres`. `/api/channels/<n>/preview` et `/return` (une image) servent en attendant
  le direct, et à la démo.
- **Ce qui ne marche pas se voit.** Chaque canal occupé a `issues` dans l'état de la régie
  (`api::issues`, affichées sur le canal) : liaison média, image de l'invité (réception, décodage),
  retour (source absente ou sans image, MXL), sortie (pas de destination « Call n », refus du
  Core). Les erreurs de ffmpeg vont au journal (les premières en WARN). Les erreurs d'API de la
  régie sont en français (`Cet invité n'est plus connecté`, `Droit manquant : …`).
- **Sources du Core** (`core::sources_checked`) : la dernière liste lue reste si le Core ne répond
  pas, avec l'erreur (montrée sur le canal). Les flux de
  Call lui-même (`call/<n>`, que le Core liste comme une source « Strata », voir plus bas) et les
  sources envoyées (`way: out`) ne sont jamais proposés en retour.
- **ICE.** webrtc-rs 0.21 ignore `nat_1to1` : les candidats « host » sont réécrits avec l'IP
  publique (`rtc::announce`, offre et candidats envoyés). Le média ne se lie qu'à l'adresse de
  l'interface publique (jamais 0.0.0.0, qui annoncerait les IP internes et 2110), sur la plage
  `udpMin…udpMax` ; ICE-TCP passif sur les mêmes ports. Pas de serveur ICE côté serveur : le
  chemin direct est essayé d'abord, le relais en secours.
- **Relais TURN intégré** (`turn.rs`, sous-ensemble de RFC 8656) : UDP et TCP sur `turnPort`,
  TLS sur le port HTTPS. Identifiants temporaires « TURN REST » : `user = <expiration>:<invitation>`,
  `pass = base64(HMAC-SHA1(secret, user))`, secret dans `turn.key` (0600), valables 12 h et liés
  à une invitation existante, non révoquée. Le relais ne relaie que vers Call lui-même : pairs
  permis = IP locale ou publique de Call **et** port dans la plage média (403 sinon). Quotas :
  8 allocations par identifiant, 400 en tout.
- **Garde** (`guard.rs`) : 120 requêtes/min par IP ; 10 jetons faux en 10 min bloquent l'IP
  15 min ; journal `connections.jsonl` (accepted, refused, early, expired, revoked, taken,
  limited, blocked, relay), visible dans Invitations › Journal.
- **En-têtes** de la page invité : CSP stricte (`default-src 'none'`, scripts et styles du site
  seulement, `connect-src 'self' wss://<hôte>`, `frame-ancestors 'none'`), X-Frame-Options DENY,
  no-referrer, HSTS, COOP/CORP, `Cache-Control: no-store` (le jeton n'est jamais mis en cache).
- **Certificat** : `tlsMode` = `acme` (Let's Encrypt TLS-ALPN-01 sur 443, cache `data/acme` ;
  sans nom de domaine : certificat de soi), `files` (PEM), `self`.
- **Jetons** : 256 bits aléatoires (base64url, 43 caractères) ; une seule session ouverte par jeton
  (« taken ») ; valables entre `opens` et `closes` ; révocables (l'invité connecté est coupé).
  Un invité arrive toujours en attente, ou seul sur son canal voulu s'il est libre et **pas à
  l'antenne** (`Board::tested`) : seule la régie met à l'antenne.

### Fichiers

| | |
|---|---|
| `main.rs` | état de l'appli, écouteur interne, `/api/me`, `/strata/access` |
| `public.rs` | écouteur public : TLS (rustls, ACME), démultiplexage TURN/HTTP, page, en-têtes, supervision |
| `turn.rs` | serveur TURN (UDP, TCP, TLS), politique, identifiants |
| `guard.rs` | limites par IP, blocage, journal des connexions |
| `signal.rs` | WebSocket de l'invité (`/j/api/ws?t=`) et de la régie (`/api/ws`) |
| `rtc.rs` | liens WebRTC (webrtc-rs) |
| `media.rs`, `channels.rs`, `engine.rs`, `image.rs` | décodeurs/codeurs ffmpeg, moteur son 10 ms, image des canaux |
| `pace.rs`, `jitter.rs`, `rt.rs` | cadence du son sur l'heure de MXL, réserves de gigue de l'invité (images, son), temps réel des fils de cadence |
| `outputs.rs` | sorties (canaux, matrice) vers les destinations du Core |
| `tally.rs` | tally : TSL UMD 3.1/5.0 (UDP) et `POST /api/tally` |
| `model.rs` | canaux, file, invités, tests, invitations, jetons |
| `invites.rs` | invitations : heures, préréglages, état, envoi planifié |
| `ext.rs` | API interne des invitations (Newsroom) |
| `mos.rs` | fournisseur de contenus MOS |
| `mail.rs` | e-mail d'invitation (SMTP de Call) |
| `off.rs` | Off : relais journaliste ↔ invité, enregistrement |
| `strata.rs`, `config.rs` | réglages décrits pour le Core (une carte par canal, clés `ch<n>Tsl`, `ch<n>MxRxCh`, `ch<n>MxTxCh`), entrées (`/strata/inputs`), `settings.json` |
| `demo.rs` | mode démo |
| `web/src/regie` | la régie (React, @strata/ui) |
| `web/src/guest` | la page invité (React, sans @strata/ui, autonome) |

## Invitations

Trois heures, en millisecondes (heure du serveur) ou par préréglage depuis l'heure d'antenne :

| Champ | Préréglages | Sans heure d'antenne |
|---|---|---|
| `send` (e-mail) | `"now"`, `"none"`, ou ms | — |
| `opens` | `"now"`, `"60"`, `"30"` (minutes avant), ou ms | `"60"`/`"30"` → maintenant |
| `closes` | `"60"`, `"120"`, `"240"` (minutes après), `"eod"` (23:59 du jour), ou ms | `"60"…"240"` → ouverture + `linkHours` |

Défauts dans les réglages (`openDefault`, `closeDefault`, `linkHours`). `closes > opens`, écart
≤ 31 jours ; à la création `closes > now`. Avant `opens`, la page dit « Lien pas encore actif ·
Ouvre à HH:MM » et réessaie seule ; après `closes`, « Lien expiré ». Un invité déjà connecté
n'est pas coupé à la fermeture, seulement à la révocation.

Le planificateur (`invites::scheduler`) envoie les e-mails à l'heure, survit aux redémarrages
(les invitations sont gardées dans `invites.json`) et rattrape un envoi manqué tant que le lien
n'est pas fermé. Échec : nouvel essai à 1, 5, 15 min puis toutes les 30 min, 6 fois au plus.

**États** (`state`) : `created` (ni e-mail ni ouverture), `scheduled` (e-mail programmé),
`sent` (e-mail parti, lien pas encore ouvert), `active` (lien ouvert, invité pas là), `test`
(connecté, en test), `ready` (tests finis, en attente), `connected` (sur un canal, ou en Off avec
le journaliste), `expired`, `revoked`.

## API interne des invitations (pour Newsroom)

Sur l'écouteur **interne** seulement (jamais côté public). Authentification comme les échanges
entre plugins : appel **depuis la machine** (127.0.0.1), **sans** session, avec
`X-Strata-App: <id du plugin>` ; l'id doit être dans le réglage `apiApps` (« newsroom » par
défaut). Le Core retire les `X-Strata-*` venus d'un navigateur. Une personne de la régie ayant
`call.invite` y a accès aussi (par le Core ; modifier et révoquer : `call.invite.edit`). Erreurs : `400` (texte : `name`, `email`, `opens`,
`closes`, `send`…), `403`, `404`, `409` (`revoked`), `502` (e-mail).

| Méthode | Chemin | |
|---|---|---|
| `GET` | `/api/ext/invites?show=&ext=&all=` | `{ invites: [Invitation], now }` ; sans `all`, sans les révoquées/expirées |
| `POST` | `/api/ext/invites` | créer → `Invitation` (avec `link`) |
| `GET` | `/api/ext/invites/{id}` | une invitation |
| `PATCH` | `/api/ext/invites/{id}` | changer (champs donnés seulement, heures comprises) |
| `POST` | `/api/ext/invites/{id}/send` | envoyer / renvoyer l'e-mail maintenant |
| `POST` | `/api/ext/invites/{id}/revoke` | révoquer (l'invité connecté est coupé) |
| `GET` | `/api/ext/events?show=&ext=` | événements en direct (SSE) |

**Création / modification** (JSON, tout facultatif en `PATCH`) :

```json
{
  "name": "Claire Martin", "role": "Maire de Lyon", "email": "claire@exemple.fr",
  "kind": "direct", "show": "France Soir", "air": 1765313700000,
  "target": 2, "fmt": "16:9",
  "send": "now", "opens": "60", "closes": "120",
  "ext": "RO-12/STORY-4/ITEM-2"
}
```

`kind` : `direct` | `off` ; `target` : 0 attente, 1–4 canal (direct) ; `fmt` : `16:9` | `9:16` ;
`air` : ms ou `null` (l'enlever) ; `ext` : référence libre de l'appelant (filtrable) ; `by` est
mis à l'id du plugin.

**Invitation** (réponse) :

```json
{
  "id": "k3m9x2p7qa", "objId": "call:k3m9x2p7qa",
  "name": "…", "role": "…", "email": "…", "kind": "direct", "show": "…",
  "air": 1765313700000, "target": 2, "fmt": "16:9",
  "created": 1765290000000, "by": "newsroom", "ext": "…",
  "sendAt": 1765290000000, "opens": 1765310100000, "closes": 1765320900000,
  "revoked": null, "mailed": 1765290002000, "mailError": null, "seen": null,
  "state": "sent",
  "tests": { "cam": "ok", "mic": "ok", "spk": "todo", "net": "todo" },
  "channel": null, "tally": null,
  "link": "https://call.exemple.fr/j/<jeton>"
}
```

`tests` (quand l'invité est connecté) : `todo` | `ok` | `warn` | `fail` ; `channel` : le canal
où il est ; `tally` : `off` | `pvw` | `pgm` de ce canal.

**Événements** : `text/event-stream`, événement `invites`, données
`{ "full": bool, "changed": [Invitation], "removed": [id], "now": ms }`. Le premier message est
complet (`full: true`, toutes les invitations, révoquées et expirées comprises), les suivants ne
portent que les changements (état, tests, canal, tally, heures…). Battement toutes les 15 s.
Reconnexion : rouvrir le flux (le premier message redonne tout).

## Contenu MOS (`[mos]` de la fiche)

Call est un fournisseur de contenus comme Graphics et Air : `kind = "guest"`.

- `GET /strata/mos/objects` → `{ objects: [Objet] }` : les invitations non révoquées et pas
  fermées depuis plus d'un jour.
- `GET /strata/mos/channels` → `{ channels: [{ id: "1"…"4", name: "Call 1"…"Call 4", kind: "player" }] }`.
- `POST /strata/mos/create` `{ op: "new" | "update" | "delete", objID, objSlug, objGroup, createdBy }` :
  `new` réserve une invitation à compléter (nom = `objSlug`, émission = `objGroup`, `ext = "mos"`)
  et rend son objet ; `update` change nom et émission ; `delete` révoque.

**Objet** :

```json
{
  "objID": "call:k3m9x2p7qa",
  "objSlug": "Claire Martin · Maire de Lyon",
  "objGroup": "France Soir",
  "objType": "VIDEO", "objTB": 25, "objDur": 0,
  "description": "Direct · Canal 2 · 16:9",
  "ready": false,
  "mosExternalMetadata": [{
    "mosSchema": "urn:strata:call",
    "mosPayload": "<call id=\"k3m9x2p7qa\" name=\"Claire Martin\" role=\"Maire de Lyon\" email=\"…\" kind=\"direct\" channel=\"2\" fmt=\"16:9\" show=\"France Soir\" air=\"1765313700000\" send=\"1765290000000\" opens=\"1765310100000\" closes=\"1765320900000\" mailed=\"1765290002000\" state=\"sent\"/>"
  }]
}
```

`description` : `Direct · Canal n · 16:9`, `Direct · Attente · 9:16` ou `Off · 16:9`.
Attributs du `mosPayload` : heures en ms (vides si absentes), `channel` = canal voulu (0 :
attente), `state` = l'état ci-dessus. `ready` : `ready` ou `connected`.

**État en direct dans les conducteurs** : Call suit `/api/mos/running-orders?rev=` du Core
(attente longue) et, pour chaque élément dont `objId` commence par `call:`, envoie
`POST /api/mos/stat { roId, storyId, itemId, objId, channel, status }` à chaque changement :
`NOT READY` (pas connecté ou en test), `READY` (prêt, ou sur un canal), `PLAY` (sur un canal à
l'antenne), `STOP` (sort de l'antenne). L'état fin (programmée, envoyée, en test…) se lit dans
l'objet et, en direct, par `/api/ext/events?ext=…`.

Pour la carte de Newsroom (« Call · Direct · Canal 2 · 16:9 », Mail / Ouvre / Ferme, état) :
créer par `POST /api/ext/invites` avec `air` = heure du sujet, `opens`/`closes` en préréglages,
`ext` = la référence de l'élément ; insérer l'objet `objId` rendu ; suivre `/api/ext/events`.

## Signalisation de l'invité (`/j/api/ws?t=<jeton>`)

Serveur → invité : `welcome {name, show, air, kind, fmt, ice, quality, phone, demo}`,
`offer {sdp}`, `ice {c}`, `view {place: wait|ch|off, ch, fmt, tally, talk, rec, joined, ret,
asking}`, `eq {eq}`, `ask {k: cam|mic}`, `off {k}`, `end {why: early|expired|revoked|taken|
unknown|limited|hang|bye, opens}`, `error`.
Invité → serveur : `rtc` (demande l'offre), `answer {sdp}`, `ice {c}`, `check {k: cam|mic|spk|net,
v}`, `stats {kbps, rtt, loss, w, h}`, `orient {portrait}`, `snap {jpg}` (vignette base64),
`caps {caps}`, `state {cam, mic, eq}`, `consent {k, ok}`, `bye`.

Allumer la caméra ou le micro à distance demande l'accord de l'invité (`ask` → Autoriser /
Refuser) ; couper est immédiat (`off`).

## Démo, essais

**Page de l'invité** (`web/src/guest`) : une étape du test par écran. Caméra, micro et connexion se
valident seuls, le casque par « Oui » ; une étape validée se rouvre d'un clic en haut. Le test `net` n'est envoyé qu'à « Rejoindre » : c'est ce qui
rend l'invité prêt (`Tests::done`), donc rien ne le place avant. Pas de choix du casque sur téléphone ;
pas de volume sur iPhone (le navigateur l'interdit). `tests/e2e/visit.js` : le test, pour tous les essais.

```sh
cd web && npm ci && npm run build && cd ..      # l'interface est embarquée dans le binaire (release)
cargo fmt && cargo clippy --release --all-targets -- -D warnings && cargo test --release
tests/e2e/demo.sh [builtin]                     # démo : régie :8107, invités https://127.0.0.1:8443
node tests/e2e/regie.js <captures>              # régie : glisser-déposer, échange, retour, modales
node tests/e2e/guest.js <captures>              # invité téléphone 390×844 + orientation, refus
node tests/e2e/builtin.js <captures>            # (demo.sh builtin) Parler → « La régie vous parle »
node tests/e2e/relay.js [tls]                   # WebRTC réel par le relais seul (TURN TCP, ou TLS)
CORE_USER=… CORE_PASS=… node tests/e2e/core.js <captures>   # par un vrai Core, sans compte (ci-dessous)
CORE=… APP=… CORE_USER=… CORE_PASS=… SOURCE="Mire 1" node tests/e2e/place.js <captures>  # hors démo (ci-dessous)
```

`STRATA_CALL_DEMO=1` : quatre canaux, invités en attente et en test (Thomas finit son test et
part seul sur le canal 4), vumètres, tally, Off, enregistrements, retour de démo. Un vrai
navigateur peut s'y connecter (WebRTC réel). `STRATA_CALL_DEV=1` : utilisateur sans le Core.
Essais unitaires : affectation des canaux et échanges, connexion automatique (jamais à
l'antenne), jetons (inconnu, tôt, expiré, révoqué), états des tests, heures et préréglages,
planification des e-mails, cadence sur une horloge simulée (10 minutes à 25p, 50p, 29,97p et
59,94p avec un réveil à ± 2 ms : ni grain vide ni grain répété ; son continu, arrêts rattrapés),
réserves de gigue (conversion de cadence, dérive, coupure réseau sans clic), TURN (défi,
allocation, refus d'un pair étranger ou d'un port hors plage, relais dans les deux sens en TCP,
identifiants expirés ou d'une autre invitation).

Essai par un vrai Core (`core.js`) : Core local (`strata-core --bind 127.0.0.1:8080`, Call
dans `apps/call/` et actif, sans `[run]`), Call en démo avec son port HTTPS occupé et sans repli :
la régie connectée apprend `http://127.0.0.1:18107`, un navigateur sans cookie ouvre le lien,
fait le test et part seul sur le canal voulu ; la régie sans session est renvoyée à la connexion.

Parcours complet hors démo (`place.js`) : le Core installé depuis sa release (pour MXL), Call
dans `apps/call/` avec `[run]` (lancé par le Core), une mire active, une destination réseau
« Call 1 » (UDP) : le retour relié par l'API du Routage (`/api/apps/call/inputs`), invité sans compte, test, glissé
sur le canal 1 ; image reçue, retour image et son reçus par l'invité (stats WebRTC), sortie vers
la destination. Le Core en HTTPS sur 443 reproduit « port 443 pris » (Call part sur 8443).

**Non testable ici** : la bibliothèque MXL (`strata_mxl::Pacer` et les écritures `write_*_at`
ne tournent qu'avec `libmxl` : leur arithmétique est rejouée dans les essais), la priorité temps
réel sous le Core, Internet et les NAT réels, les vrais flux ST 2110 et les destinations
SDI/2110/NDI du Core, l'envoi SMTP réel, Let's Encrypt, un tally de
mélangeur réel, les conducteurs MOS d'un vrai Core/Newsroom, les vrais téléphones (zoom,
exposition, lampe), l'enregistrement Off réel par ffmpeg.

## Ce que le Core pourrait ajouter

- Un envoi d'e-mail pour les plugins (Call a aujourd'hui son propre SMTP dans ses réglages).
- Un tally des sources/destinations (Call écoute TSL UMD et offre `POST /api/tally`).
- Une notification « objets MOS changés » poussée par le fournisseur (Newsroom lit l'état fin par
  `/api/ext/events` en attendant).
- La notion d'écouteur public (DMZ) d'un plugin : ports à ouvrir, certificat, affichage dans le
  Core.
- L'adresse publique d'un plugin par le relais (sous-domaine ou port + 10 000, HTTPS ou non) donnée
  au plugin (variable d'environnement ou en-tête), au lieu de l'apprendre des requêtes de la régie.
- Les flux MXL d'un plugin groupés par flux : `strata-mxl` étiquette chaque flux
  `grouphint = "Strata:<label>"` et le Core (`sources::app_flows`) groupe sur ce qui précède `:`,
  donc les huit flux de Call (« Call 1…4 », image et son) deviennent une seule source « Strata »
  (une image, quatre sons). Grouper sur le libellé (« Call 1:Video ») donnerait quatre sources.
- Dans un champ `list` des réglages, `width` est compté en `fr` (70 = 70 fois les autres
  colonnes) et le Core ajoute toujours une option vide « — » aux `select` : Call n'utilise plus de
  `list` pour ses canaux (une carte par canal, toujours quatre).
