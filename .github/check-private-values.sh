#!/usr/bin/env bash
# Fails when a tracked file holds something that belongs to one person: a home folder, a Tailscale name or
# address, an address in a private network, an email address or a private key. Examples use the names and
# numbers allowed here. The git of a Mac doesn't know `\b` and would find nothing with it.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

n='[0-9]{1,3}'
# In this order: sample names; a router's usual first addresses; mail that nobody gets, and the contacts of
# other projects. Pictures are called `icon@2x.png`.
allowed=(
  -e ':/(Users|home)/((sam|ann|someone|you|user|me|name|test|example|runner|linuxbrew)([^A-Za-z0-9_]|$)|\.\.\.)'
  -e ':tail(1234|9999)\.ts\.net$'
  -e "[^0-9]100\.(64\.0\.$n|100\.100\.[12]00)[^0-9]?$"
  -e "[^0-9](10\.0\.[01]\.[0-9]{1,2}|192\.168\.1\.[0-9]{1,2})[^0-9]?$"
  -e '[@.][Ee]xample(\.(com|org|net))?$|@evil\.com$|@[^:]*\.(local|internal|tail1234\.ts\.net)$|@[0-9]x\.[a-z]+$'
  -e ':(git|secret)@(github|GitHub|gitlab)\.com$|:user@code\.norfbay\.ai$|@prod\.external-example\.com$|noreply'
  -e '^(third_party/|crates/nb-core/assets/acp-registry\.json:).*:[^:]+@[^:]+$'
)
found=$(git grep -nIoE \
  -e '/(Users|home)/[A-Za-z0-9._-]+' \
  -e 'tail[0-9a-f]{4,}\.ts\.net' \
  -e "(^|[^0-9.])100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])\.$n\.$n([^0-9]|$)" \
  -e "(^|[^0-9.])(10\.$n|192\.168|172\.(1[6-9]|2[0-9]|3[01]))\.$n\.$n([^0-9]|$)" \
  -e '[A-Za-z0-9._%+-]+@([A-Za-z0-9-]+\.)+[A-Za-z]{2,}' \
  -- . ':!*.lock' ':!.github/check-private-values.sh' |
  grep -vE "${allowed[@]}" || true)
# After the first line of a real key comes a long line of letters. The samples in tests are shorter.
keys=$(git grep -hIE -A1 -e '-----BEGIN [A-Z ]*PRIVATE KEY' -- . | grep -cE '(^|[^A-Za-z0-9+/=])[A-Za-z0-9+/=]{60,}' || true)

if [ -n "$found" ]; then
  echo "These lines hold values from one person's computer. Use a setting, detection, or a neutral example:"
  echo "$found"
fi
if [ "$keys" != 0 ]; then
  echo "A private key is in these files. Remove it, and replace the key wherever it is used:"
  git grep -lIE -e '-----BEGIN [A-Z ]*PRIVATE KEY' -- .
fi
[ -z "$found" ] && [ "$keys" = 0 ]
