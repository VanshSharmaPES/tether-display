#!/usr/bin/env bash
# Download the newest unsigned tether.ipa built by CI (GitHub Actions) into dist/.
# Needs the GitHub CLI logged in (`gh auth status`): artifact downloads require a login,
# even on a public repo.
set -euo pipefail
cd "$(dirname "$0")/.."
run=$(gh run list --workflow ios.yml --branch main --status success --limit 1 --json databaseId --jq '.[0].databaseId')
if [[ -z "$run" ]]; then
  echo "no successful iOS build found; start one with: gh workflow run ios.yml" >&2
  exit 1
fi
rm -rf dist && mkdir -p dist
gh run download "$run" -n tether-ipa -D dist
echo "dist/tether.ipa  (from CI run $run)"
