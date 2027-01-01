// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Shell completion scripts for bash and zsh.

pub fn bash() -> &'static str {
    r#"# bash completion for namvan
# Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
# SPDX-License-Identifier: GPL-3.0-only
# Additional terms under GPL section 7: see NOTICE.md (namvan about).
_namvan() {
  local cur prev
  cur="${COMP_WORDS[COMP_CWORD]}"
  prev="${COMP_WORDS[COMP_CWORD-1]}"
  local cmds="daemon start list ls read send attach screen rename stop close prune wait whoami status msg hook agents guide font ping info resume doctor completions version about help"
  if [[ ${COMP_CWORD} -eq 1 ]]; then
    COMPREPLY=( $(compgen -W "${cmds} --help --version --home" -- "${cur}") )
    return
  fi
  case "${COMP_WORDS[1]}" in
    daemon) COMPREPLY=( $(compgen -W "start stop status" -- "${cur}") ) ;;
    start) COMPREPLY=( $(compgen -W "--private --name --parent --no-parent --cwd --cols --rows" -- "${cur}") ) ;;
    agents) COMPREPLY=( $(compgen -W "setup status uninstall" -- "${cur}") ) ;;
    guide) COMPREPLY=( $(compgen -W "install uninstall" -- "${cur}") ) ;;
    font) COMPREPLY=( $(compgen -W "install" -- "${cur}") ) ;;
    completions) COMPREPLY=( $(compgen -W "bash zsh" -- "${cur}") ) ;;
    msg) COMPREPLY=( $(compgen -W "send recv" -- "${cur}") ) ;;
    hook) COMPREPLY=( $(compgen -W "claude codex pi" -- "${cur}") ) ;;
    status) COMPREPLY=( $(compgen -W "working waiting idle done" -- "${cur}") ) ;;
  esac
}
complete -F _namvan namvan
"#
}

pub fn zsh() -> &'static str {
    r#"#compdef namvan
# Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
# SPDX-License-Identifier: GPL-3.0-only
# Additional terms under GPL section 7: see NOTICE.md (namvan about).
_namvan() {
  local -a commands
  commands=(
    'daemon:start, stop, or inspect the daemon'
    'start:start a session'
    'list:list sessions'
    'read:read session output'
    'send:send text to a session'
    'attach:attach to a session'
    'screen:print the current screen'
    'rename:rename a session'
    'stop:stop a session'
    'close:remove an exited session'
    'prune:remove exited non-agent sessions'
    'wait:wait for a session'
    'status:set or show status'
    'msg:send or receive messages'
    'hook:record an agent hook event'
    'agents:install or inspect agent hooks'
    'guide:print or install the collaboration guide'
    'resume:resume a saved agent conversation'
    'doctor:check the local install'
    'about:show version, copyright and license terms'
    'completions:print a shell completion script'
    'font:OpenMono Nerd notes'
    'ping:check the daemon'
    'info:show one session'
  )
  if (( CURRENT == 2 )); then
    _describe 'command' commands
    return
  fi
  case "${words[2]}" in
    daemon) _values 'daemon' start stop status ;;
    start) _values 'options' --private --name --parent --no-parent --cwd --cols --rows ;;
    agents) _values 'agents' setup status uninstall ;;
    guide) _values 'guide' install uninstall ;;
    completions) _values 'shell' bash zsh ;;
    hook) _values 'agent' claude codex pi ;;
  esac
}
_namvan "$@"
"#
}
