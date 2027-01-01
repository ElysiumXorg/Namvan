#!/bin/sh
# Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
# SPDX-License-Identifier: GPL-3.0-only
# Additional terms under GPL section 7 apply: see NOTICE.md.

# Install namvan for the current user. Does not start the daemon.
set -eu

ROOT=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
PREFIX=${PREFIX:-"$HOME/.local"}
BINDIR="$PREFIX/bin"
DOCDIR="$PREFIX/share/doc/namvan"
COMPDIR="$PREFIX/share/namvan/completions"
BASHDIR="$PREFIX/share/bash-completion/completions"
ZSHDIR="$PREFIX/share/zsh/site-functions"

if [ "${1:-}" = "--uninstall" ]; then
  exec "$ROOT/uninstall.sh"
fi

BIN=""
if [ -x "$ROOT/namvan" ]; then
  BIN="$ROOT/namvan"
elif [ -x "$ROOT/target/release/namvan" ]; then
  BIN="$ROOT/target/release/namvan"
else
  echo "install.sh: use the package for your platform or run cargo build --release --locked first" >&2
  exit 1
fi

# Never overwrite the executable a running daemon has mapped. Generate both
# completions with the new binary before replacing the installed one by rename.
mkdir -p "$BINDIR"
stage=$(mktemp -d "$BINDIR/.namvan.XXXXXX")
trap 'rm -rf "$stage"' EXIT
cp "$BIN" "$stage/namvan"
chmod 755 "$stage/namvan"
"$stage/namvan" completions bash > "$stage/namvan.bash"
"$stage/namvan" completions zsh > "$stage/_namvan"

mkdir -p "$DOCDIR" "$COMPDIR" "$BASHDIR" "$ZSHDIR"
cp "$ROOT/LICENSE" "$ROOT/NOTICE.md" "$ROOT/TRADEMARKS.md" "$ROOT/THIRD_PARTY.md" "$DOCDIR/"
mv -f "$stage/namvan.bash" "$stage/_namvan" "$COMPDIR/"
cp "$COMPDIR/namvan.bash" "$BASHDIR/namvan"
cp "$COMPDIR/_namvan" "$ZSHDIR/_namvan"
mv -f "$stage/namvan" "$BINDIR/"

echo "installed $BINDIR/namvan"
echo "completions: $COMPDIR"
echo "license and notices: $DOCDIR"
case ":$PATH:" in
  *":$BINDIR:"*) ;;
  *) echo "add $BINDIR to PATH" ;;
esac
echo "run: namvan doctor"
