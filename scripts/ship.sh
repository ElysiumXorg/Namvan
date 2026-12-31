#!/bin/sh
# Commit only what was staged and push only after checking the resulting history.
set -eu
cd "$(dirname "$0")/.."
if [ "$#" -lt 1 ] || [ "$#" -gt 2 ] || [ -z "$1" ]; then
  echo 'usage: scripts/ship.sh "Subject" ["Body"]' >&2
  exit 2
fi
python3 scripts/scan.py staged --message="$1" --message="${2-}"
if [ "$#" -eq 2 ]; then
  git commit -m "$1" -m "$2"
else
  git commit -m "$1"
fi
python3 scripts/scan.py history
git push
