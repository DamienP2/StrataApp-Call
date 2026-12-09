#!/usr/bin/env bash
# La version d'une release dans Cargo.toml, strata-app.toml et web/package.json : donnée
# (« 0.2.0 ») ou tirée de l'étiquette (v0.2 → 0.2.0).
set -euo pipefail
v="${1:-${GITHUB_REF_NAME:-}}"
v="${v#v}"
[[ "$v" =~ ^[0-9]+\.[0-9]+$ ]] && v="$v.0"
if ! [[ "$v" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]]; then
  echo "version invalide : '$v'" >&2
  exit 1
fi
sed -i "0,/^version = \".*\"/s//version = \"$v\"/" Cargo.toml
sed -i "s/^version = \".*\"/version = \"$v\"/" strata-app.toml
if [ -f web/package.json ]; then
  node -e "const f='web/package.json';const p=require('./'+f);p.version='$v';require('fs').writeFileSync(f,JSON.stringify(p,null,2)+'\n')"
fi
echo "$v"
