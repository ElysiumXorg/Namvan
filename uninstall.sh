#!/bin/sh
# Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
# SPDX-License-Identifier: GPL-3.0-only
# Additional terms under GPL section 7 apply: see NOTICE.md.

# Remove the installed binary, completions and notices. Leaves ~/.namvan unless --purge.
set -eu

PREFIX=${PREFIX:-"$HOME/.local"}
BINDIR="$PREFIX/bin"
DOCDIR="$PREFIX/share/doc/namvan"
COMPDIR="$PREFIX/share/namvan"

runtime=${NAMVAN_HOME:-"$HOME/.namvan"}
if [ "${1:-}" = "--purge" ] && [ -S "$runtime/namvan.sock" ]; then
  echo "stop the daemon with namvan daemon stop before purging" >&2
  exit 1
fi

rm -f "$BINDIR/namvan"
rm -f "$DOCDIR/LICENSE" "$DOCDIR/NOTICE.md" "$DOCDIR/TRADEMARKS.md" "$DOCDIR/THIRD_PARTY.md"
rmdir "$DOCDIR" 2>/dev/null || :
rm -f "$COMPDIR/completions/namvan.bash" "$COMPDIR/completions/_namvan"
rmdir "$COMPDIR/completions" "$COMPDIR" 2>/dev/null || :
rm -f "$PREFIX/share/bash-completion/completions/namvan"
rm -f "$PREFIX/share/zsh/site-functions/_namvan"

if [ "${1:-}" = "--purge" ]; then
  # A custom runtime directory may also contain files not owned by Namvan.
  if [ "$runtime" = "$HOME/.namvan" ] || [ -f "$runtime/namvan.log" ]; then
    for file in namvan.log namvan.log.previous namvan.pid start.lock state.json state.tmp recovery.json recovery.tmp config config.tmp ui.conf ui.tmp; do
      rm -f -- "$runtime/$file"
    done
    if [ "$runtime" = "$HOME/.namvan" ]; then
      rmdir "$runtime" 2>/dev/null || :
    fi
    echo "removed saved namvan state"
  else
    echo "left unrecognized runtime directory in place: $runtime"
  fi
fi

echo "removed namvan from $BINDIR"
echo "agent hooks and skills were left in place; remove them with namvan agents uninstall and namvan guide uninstall before uninstalling if you still have the binary"
