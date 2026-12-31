#!/bin/sh
# Install namvan for the current user. Does not start the daemon.
set -eu

ROOT=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
PREFIX=${PREFIX:-"$HOME/.local"}
BINDIR="$PREFIX/bin"
COMPDIR="$PREFIX/share/namvan/completions"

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

mkdir -p "$BINDIR" "$COMPDIR"
cp "$BIN" "$BINDIR/namvan"
chmod 755 "$BINDIR/namvan"
"$BINDIR/namvan" completions bash > "$COMPDIR/namvan.bash"
"$BINDIR/namvan" completions zsh > "$COMPDIR/_namvan"

mkdir -p "$HOME/.local/share/bash-completion/completions"
cp "$COMPDIR/namvan.bash" "$HOME/.local/share/bash-completion/completions/namvan"
mkdir -p "$HOME/.local/share/zsh/site-functions"
cp "$COMPDIR/_namvan" "$HOME/.local/share/zsh/site-functions/_namvan"

echo "installed $BINDIR/namvan"
echo "completions: $COMPDIR"
case ":$PATH:" in
  *":$BINDIR:"*) ;;
  *) echo "add $BINDIR to PATH" ;;
esac
echo "run: namvan doctor"
