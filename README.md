# Strata Call

Des invités en visio pour l'antenne, depuis leur navigateur (téléphone ou ordinateur, sans rien
installer). Plugin du Core (port 8107), ouvert depuis Strata Core.

- **Canaux** : quatre canaux. Les invités testés attendent à gauche ; on les glisse sur un canal
  (échange si le canal est pris), d'un canal à l'autre ou en attente. Par canal : son image et
  son retour en direct, tally ANTENNE / PRÉVISU, qualité du réseau, format 16:9 | 9:16 ; sous
  l'image, couper la caméra ou le micro (les rallumer demande l'accord de l'invité), les choisir,
  vumètre et gain ; sous le retour, sa source d'image et de son. La source de la matrice, commune
  aux quatre canaux, est en haut. Équipement de l'invité (zoom, exposition…), raccrocher.
- **Flux** : tout se relie dans le Routage du Core ; la source d'un retour et de la matrice se choisit
  aussi sur la page Canaux (c'est le même lien). Les sorties :
  chaque canal (« Call 1…4 » : l'image et le micro de l'invité) et, en mode Matrice, « Matrice »
  (le micro de chaque invité sur sa voie, vers un flux ST 2110 son). Les entrées : par canal
  « Call n » et « Call n N-1 » (le retour) et, en mode Matrice, « Matrice ».
- **Retour** : par canal, une source vidéo et un son (aucune source : le son de l'image ; sinon
  une source séparée, un N-1), plus l'intercom par-dessus.
- **Intercom** : « Matrice » (l'entrée et la sortie « Matrice » vont à la matrice d'ordres, chaque
  canal y a ses voies, réglées dans Réglages › Call › Intercom ; la régie parle depuis ses panels)
  ou « Intégré » (Parler maintenu ou verrouillé, Écouter, Couper, Parler à tous). L'invité n'a aucun bouton : son micro sert aussi d'ordre retour.
- **Invitations** : e-mail (planifié ou tout de suite), lien et QR code ; trois heures (envoi,
  ouverture, fermeture du lien) ; canal voulu (l'invité y va seul à la fin de son test si le canal
  est libre et pas à l'antenne) ; révocation à tout moment ; journal des connexions.
- **Invité** : Bienvenue → le test, une chose par écran (caméra, micro, casque, connexion ; choix des
  appareils, volume, musique d'essai) → Rejoindre → « Tournez votre téléphone » si besoin →
  « C'est prêt » → le retour en plein écran, son image en incrustation, « La régie vous parle »,
  ANTENNE, demande d'accord pour rallumer caméra ou micro. Une barre : micro, caméra, volume du
  casque, raccrocher.
- **Off** : entretien journaliste ↔ invité enregistré (mixé ou pistes séparées), lecture, envoi
  vers le stockage du Core.
- **Newsroom** : chaque invitation est un objet MOS `call:<id>` (état en direct), et une API
  interne permet à Newsroom de créer et suivre les invitations (voir CLAUDE.md).

Tous les réglages (intercom, côté public, certificat, ports, relais, e-mail, qualités) sont dans
le Core, Réglages › Call ; les flux, dans son Routage. L'interface du plugin ne garde que les gestes.

## Postes de travail

Le Core donne, poste par poste (*Exploitation › Postes*), deux droits par canal :

- **Antenne** (`X-Strata-Station-Outputs`) : placer un invité, raccrocher, son équipement, le gain, le
  format, couper, son retour, lui parler ;
- **Préparation** (`X-Strata-Station-Prep-Outputs`) : les invitations, les invités en attente et en
  test, et les réglages d'un canal tant qu'il est libre.

Un canal sans l'un ni l'autre ne se montre pas. **La main** : un seul poste commande un canal à la
fois, le premier qui y agit ; son nom se montre sur le canal. Un autre poste clique *Prendre la
main* : rien ne change à l'antenne. Elle s'oublie au redémarrage de Call. Le tally, MOS et les invités
placés d'office n'y sont pas soumis.

## Déploiement (DMZ)

Deux écouteurs : l'interne (`STRATA_APP_BIND`, régie et Core) et le public (invités seulement :
page, signalisation, média, relais). Rien du côté public ne mène à la régie, au Core ou aux flux.

| Ouvrir vers Internet | Pour |
|---|---|
| TCP 443 | page des invités (HTTPS), signalisation (WSS), relais TURN en TLS, Let's Encrypt (TLS-ALPN-01) |
| UDP + TCP 3478 | STUN et relais TURN |
| UDP + TCP 40000–40099 | média WebRTC (UDP) et ICE-TCP |
| Sortant | SMTP (e-mails), Let's Encrypt (ACME) |

Ports, adresse publique (NAT 1:1), certificat (Let's Encrypt, fichiers ou de soi) : Réglages ›
Call › Côté public, Média et relais.

Sans écouteur public (443 pris ou interdit), Call essaie le port de repli (8443 par défaut), et
les invités passent aussi par le Core : `/j/` est public dans la fiche (`[relay] public`), donc
`https://call.<serveur>/j/<jeton>` ou `https://<serveur>:18107/j/<jeton>` s'ouvre sans compte
Strata. La régie l'indique (« Accès invités : port 443 indisponible »), l'état est dans Réglages ›
Call › Côté public.

**Strata Gate** (`src/gate.rs`) : quand Call y est autorisé (Core › Système › Gate), les liens portent
l'adresse de Gate, la page des invités y passe et leur son et image aussi (relais TURN tenu ici,
joint par le port UDP 3478 de Gate) : rien à ouvrir vers le Core ni vers Call.

## Droits

Un par geste (`strata-app.toml`), en plus de ce que le poste peut commander :

- `call.access` voir ;
- `call.place` placer (et recevoir le tally d'une personne), `call.hang` raccrocher, `call.device`
  couper la caméra, le micro ou le son du canal, `call.equipment` l'équipement, le format et le gain,
  `call.return` le retour et la matrice, `call.talk` parler (mode Intégré) ;
- `call.invite` créer et envoyer, `call.invite.edit` modifier, révoquer et supprimer,
  `call.contacts` le journal des connexions ;
- `call.off` l'entretien et l'enregistrement, `call.off.listen` lire et envoyer un enregistrement,
  `call.off.delete` le supprimer.

## Développement

```sh
cd web && npm ci && npm run build && cd ..
cargo build --release
tests/e2e/demo.sh            # démo : régie http://127.0.0.1:8107, invités https://127.0.0.1:8443/j/…
```

`STRATA_CALL_DEMO=1` simule quatre canaux, des invités en attente et en test, des vumètres, un Off
et des enregistrements. `STRATA_CALL_DEV=1` : un utilisateur de développement sans le Core.
