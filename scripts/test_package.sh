#!/usr/bin/env bash
# Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
# SPDX-License-Identifier: GPL-3.0-only
# Additional terms under GPL section 7 apply: see NOTICE.md.

# Exercise the release archive, not the build tree. Run from the repository root.
set -Eeuo pipefail

archive=$1
version=$(awk -F '"' '/^version = / {print $2; exit}' Cargo.toml)
work=$(mktemp -d /tmp/namvan-package.XXXXXX)
package="$work/$(basename "$archive" .tar.gz)"
export PREFIX="$work/install prefix" NAMVAN_HOME="$work/runtime"
cleanup() {
  if [[ -S "$work/runtime/namvan.sock" ]]; then
    "$package/namvan" --home "$work/runtime" daemon stop
  fi
  rm -rf "$work"
}
trap cleanup EXIT
trap 'echo "Package check failed at line $LINENO: $BASH_COMMAND" >&2' ERR

tar -xzf "$archive" -C "$work"
cd "$package"
echo 'Check license notices and corresponding source'
legal=(LICENSE NOTICE.md TRADEMARKS.md THIRD_PARTY.md)
tar -xzf source.tar.gz -C "$work"
for file in "${legal[@]}" README.md ARCHITECTURE.md CHANGELOG.md install.sh uninstall.sh; do
  test -s "$file"
  cmp "$file" "$work/namvan-source/$file"
done
for file in Cargo.toml Cargo.lock src/main.rs; do
  cmp "$OLDPWD/$file" "$work/namvan-source/$file"
done
grep -q 'GNU GENERAL PUBLIC LICENSE' LICENSE
grep -q 'Based on Namvan by Debi Kurnia' NOTICE.md
grep -q 'Copyright (c) 2026 tilik contributors' THIRD_PARTY.md

install_paths() {
  bin="$1/bin/namvan"
  docs="$1/share/doc/namvan"
  completions="$1/share/namvan/completions"
  bash_file="$1/share/bash-completion/completions/namvan"
  zsh_file="$1/share/zsh/site-functions/_namvan"
}
check_install() {
  cmp namvan "$bin"
  [[ $("$bin" -V) == "namvan $version" ]]
  [[ $("$bin" --version) == *GPL-3.0-only* ]]
  for file in "${legal[@]}"; do
    cmp "$file" "$docs/$file"
  done
  cmp "$completions/namvan.bash" "$bash_file"
  cmp "$completions/_namvan" "$zsh_file"
  "$bin" completions bash | cmp - "$bash_file"
  "$bin" completions zsh | cmp - "$zsh_file"
}
check_removed() {
  for file in "${legal[@]}"; do
    [[ ! -e $docs/$file ]]
  done
  for path in "$bin" "$completions/namvan.bash" "$completions/_namvan" "$bash_file" "$zsh_file"; do
    [[ ! -e $path ]]
  done
}

echo 'Check first install and shell completions'
install_paths "$PREFIX"
./install.sh
check_install
[[ ! -e $NAMVAN_HOME ]]
bash -ec '
  source "$1"
  complete -p namvan
  COMP_WORDS=(namvan start --pri)
  COMP_CWORD=2
  _namvan
  [[ ${COMPREPLY[0]} == --private ]]
' bash "$bash_file"
zsh -ec '
  fpath=("$1" $fpath)
  autoload -Uz compinit
  # Exclude insecure fpath entries instead of prompting on a runner without a TTY.
  compinit -D -i
  [[ ${_comps[namvan]} == _namvan ]]
  autoload +X _namvan
  [[ ${functions_source[_namvan]} -ef "$1/_namvan" ]]
' zsh "${zsh_file%/*}"

echo 'Check reinstall with a live session and refusal to purge a running daemon'
"$bin" start --no-parent --name demo -- grep -qx hello
before=$("$bin" daemon status)
printf 'outdated\n' > "$bash_file"
./install.sh
check_install
if ./uninstall.sh --purge; then
  echo 'Purge succeeded while the daemon was running' >&2
  exit 1
fi
check_install
[[ $("$bin" daemon status) == "$before" ]]
"$bin" send demo -- hello
[[ $("$bin" wait demo) == 0 ]]
"$bin" daemon stop

echo 'Check ordinary uninstall and recovery after reinstall'
printf 'theme=day\n' > "$NAMVAN_HOME/config"
printf 'keep\n' > "$completions/unrelated"
printf 'keep\n' > "$docs/unrelated"
for file in state.json recovery.json config; do
  cp "$NAMVAN_HOME/$file" "$work/$file"
done
./uninstall.sh
check_removed
grep -qx keep "$docs/unrelated"
grep -qx keep "$completions/unrelated"
for file in state.json recovery.json config; do
  cmp "$work/$file" "$NAMVAN_HOME/$file"
done
./install.sh
check_install
"$bin" info demo --json | grep -q '"restored":true'
"$bin" daemon stop

echo 'Check selective purge and preservation of an unrecognized directory'
touch "$NAMVAN_HOME"/{namvan.log.previous,state.tmp,recovery.tmp,config.tmp,ui.conf,ui.tmp}
printf 'keep\n' > "$NAMVAN_HOME/unrelated"
./uninstall.sh --purge
check_removed
[[ $(ls -A "$NAMVAN_HOME") == unrelated ]]
grep -qx keep "$docs/unrelated"
grep -qx keep "$completions/unrelated"
grep -qx keep "$NAMVAN_HOME/unrelated"
printf 'keep\n' > "$NAMVAN_HOME/state.json"
./uninstall.sh --purge
grep -qx keep "$NAMVAN_HOME/state.json"

# Only the disposable hosted account also exercises the real default locations.
if [[ ${RUNNER_ENVIRONMENT:-} == github-hosted ]]; then
  echo 'Check default install and purge on the hosted runner'
  unset PREFIX NAMVAN_HOME
  mkdir "$HOME/.namvan"
  printf 'theme=day\n' > "$HOME/.namvan/config"
  install_paths "$HOME/.local"
  ./install.sh
  check_install
  ./uninstall.sh --purge
  check_removed
  [[ ! -e $HOME/.namvan ]]
fi
