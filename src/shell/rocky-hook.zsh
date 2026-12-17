# rocky-hook.zsh — the rocky Zsh shell hook. Sourced from ~/.zshrc (or
# $ZDOTDIR/.zshrc) via the managed block.
#
# Contract: this file must NEVER break the shell. Every path fails silent and
# returns 0. Hot path is pure Zsh (< 10 ms p95); node is spawned only in the
# background via `&!`, and only when a command fails or a fix-link attempt is
# worth it (pending flag exists). Command text is streamed over stdin via
# `printf '%s'` — never passed in argv and never written via here-strings.

# interactive shells only — scripts and CI never touched
[[ -o interactive ]] || return 0

# idempotent load guard — sourcing .zshrc twice must not double-register or
# re-report shell-env
[[ -n "${__rocky_zsh_hook_loaded:-}" ]] && return 0
__rocky_zsh_hook_loaded=1

ROCKY_HOOK_VERSION="0.7.0"
__rocky_home="${ROCKY_HOME:-$HOME/.rocky}"
__rocky_bin="${ROCKY_BIN:-rocky}"
__rocky_disabled=""
__rocky_warned=""
__rocky_last_cmd=""
__rocky_last_cwd=""
__rocky_speech_seq=0
typeset -ga __rocky_speech_ids
__rocky_speech_ids=()
__rocky_speech_file=""

# Report the config dirs to the desktop app once per shell, at load only (never
# from __rocky_precmd). The hook binary is optional: a missing or failing one is
# ignored. Runs inside a short-lived function with local no_monitor/no_notify so
# `&!` never prints job control notices to the interactive prompt.
__rocky_report_shell_env() {
  emulate -L zsh
  setopt no_monitor no_notify
  local __rocky_shell_env_bin="$__rocky_home/bin/rocky-hook"
  [[ -x "$__rocky_shell_env_bin" ]] || __rocky_shell_env_bin+=".exe"
  if [[ -x "$__rocky_shell_env_bin" ]]; then
    { "$__rocky_shell_env_bin" shell-env >/dev/null 2>&1 </dev/null &! } 2>/dev/null
  fi
  return 0
}
__rocky_report_shell_env
unfunction __rocky_report_shell_env 2>/dev/null || :

# Native Zsh hook registration via add-zsh-hook (ships with Zsh).
autoload -Uz add-zsh-hook || return 0

__rocky_preexec() {
  emulate -L zsh
  [[ -n "$__rocky_disabled" || -n "${ROCKY_OFF:-}" ]] && return 0
  __rocky_last_cmd="$1"
  __rocky_last_cwd="$PWD"
  return 0
}

# One speech file per handler spawn, owned by THIS shell session.
# Sets __rocky_speech_file on success. Returns non-zero when no name could be
# claimed, and the caller then spawns without the variable.
__rocky_speech_claim() {
  emulate -L zsh
  local __rocky_name=""
  __rocky_speech_file=""
  [[ -d "$__rocky_home" && ! -L "$__rocky_home" ]] || return 1
  (( __rocky_speech_seq += 1 ))
  __rocky_name="$$.${RANDOM}.${RANDOM}.${__rocky_speech_seq}.txt"
  [[ -e "$__rocky_home/hook-speech/$__rocky_name" || -L "$__rocky_home/hook-speech/$__rocky_name" ]] && return 1
  __rocky_speech_ids+=("$__rocky_name")
  while (( ${#__rocky_speech_ids} > 32 )); do
    command rm -f "$__rocky_home/hook-speech/${__rocky_speech_ids[1]}" >/dev/null 2>&1
    shift __rocky_speech_ids
  done
  __rocky_speech_file="$__rocky_home/hook-speech/$__rocky_name"
  return 0
}

# Print, then remove, every claimed speech file that has appeared.
__rocky_drain_speech() {
  emulate -L zsh
  local __rocky_name="" __rocky_path=""
  local -a __rocky_keep
  __rocky_keep=()
  (( ${#__rocky_speech_ids} )) || return 0
  for __rocky_name in "${__rocky_speech_ids[@]}"; do
    __rocky_path="$__rocky_home/hook-speech/$__rocky_name"
    if [[ -f "$__rocky_path" && ! -L "$__rocky_path" ]]; then
      if command cat "$__rocky_path" >&2 2>/dev/null; then
        command rm -f "$__rocky_path" >/dev/null 2>&1
        continue
      fi
    fi
    __rocky_keep+=("$__rocky_name")
  done
  __rocky_speech_ids=("${__rocky_keep[@]}")
  return 0
}

__rocky_precmd() {
  local exit_code=$?
  # First line captures the hooked command's exit code before emulate resets options.
  emulate -L zsh
  setopt no_monitor no_notify
  [[ -n "$__rocky_disabled" || -n "${ROCKY_OFF:-}" ]] && return 0
  __rocky_drain_speech || :
  [[ -n "$__rocky_last_cmd" ]] || return 0
  local cmd="$__rocky_last_cmd"
  local cwd="${__rocky_last_cwd:-$PWD}"
  __rocky_last_cmd=""
  __rocky_last_cwd=""

  # Denylist: shell builtins and rocky's own invocations carry no information
  # worth remembering, and a naive hook would double-record `rocky run` failures
  # on top of run.ts's own deep record. Pure first-word match — no subshells,
  # no external binaries, no node spawn.
  local first_word="${cmd#"${cmd%%[![:space:]]*}"}"
  first_word="${first_word%%[[:space:]]*}"
  case "$first_word" in
    cd|pushd|popd|export|alias|source|.|rocky|*/rocky)
      return 0
      ;;
  esac

  if ! command -v "$__rocky_bin" >/dev/null 2>&1; then
    if [[ -z "$__rocky_warned" ]]; then
      printf 'rocky: rocky binary not found; the hook is now inactive.\n' >&2
      __rocky_warned=1
      __rocky_disabled=1
    fi
    return 0
  fi

  if (( exit_code != 0 )); then
    if __rocky_speech_claim; then
      { printf '%s' "$cmd" | ROCKY_HOOK_SPEECH_FILE="$__rocky_speech_file" "$__rocky_bin" _hookfail --stdin "$exit_code" "$cwd" >/dev/null 2>&1 &! } 2>/dev/null
    else
      { printf '%s' "$cmd" | "$__rocky_bin" _hookfail --stdin "$exit_code" "$cwd" >/dev/null 2>&1 &! } 2>/dev/null
    fi
  elif [[ -f "$__rocky_home/pending" ]]; then
    if __rocky_speech_claim; then
      { printf '%s' "$cmd" | ROCKY_HOOK_SPEECH_FILE="$__rocky_speech_file" "$__rocky_bin" _hooksuccess --stdin "$cwd" >/dev/null 2>&1 &! } 2>/dev/null
    else
      { printf '%s' "$cmd" | "$__rocky_bin" _hooksuccess --stdin "$cwd" >/dev/null 2>&1 &! } 2>/dev/null
    fi
  fi
  return 0
}

add-zsh-hook preexec __rocky_preexec
add-zsh-hook precmd __rocky_precmd
