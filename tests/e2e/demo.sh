#!/usr/bin/env bash
# Lance Call en démo pour les essais Playwright : régie sur 127.0.0.1:8107, côté public en HTTPS
# (certificat de soi) sur 127.0.0.1:8443, relais TURN sur 13478. `demo.sh builtin` : intercom
# intégré. Données dans un dossier temporaire (ou $DATA).
set -euo pipefail
cd "$(dirname "$0")/../.."
DATA="${DATA:-$(mktemp -d)}"
M=matrix; [ "${1:-}" = builtin ] && M=builtin
mkdir -p "$DATA"
cat > "$DATA/settings.json" <<J
{"publicUrl":"https://127.0.0.1:8443","publicBind":"127.0.0.1","httpsPort":8443,"tlsMode":"self","turnPort":13478,"udpMin":41000,"udpMax":41099,"intercom":"$M"}
J
echo "données : $DATA" >&2
exec env STRATA_CALL_DEMO=1 STRATA_CALL_DEV=1 STRATA_APP_DATA="$DATA" STRATA_CORE_URL=http://127.0.0.1:1 ./target/release/strata-call
