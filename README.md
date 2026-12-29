# Rocky
<p align="center"><img src="https://raw.githubusercontent.com/poggufanz/rocky/main/assets/rocky-logo.svg" alt="rocky" width="320"></p>
<p align="center"><img src="https://raw.githubusercontent.com/poggufanz/rocky/main/assets/rocky.webp" alt="rocky dash: every change Rocky recorded for one file, the diff beside the notes that explain it"></p>

[![CI](https://github.com/poggufanz/rocky/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/poggufanz/rocky/actions/workflows/ci.yml)
[![npm](https://img.shields.io/npm/v/@poggufanz/rocky-cli?style=flat-square)](https://www.npmjs.com/package/@poggufanz/rocky-cli)
[![MIT license](https://img.shields.io/badge/license-MIT-blue.svg?style=flat-square)](LICENSE)

[Release v3.0.0](https://github.com/poggufanz/rocky/releases/tag/v3.0.0) | [Changelog](CHANGELOG.md) | [License](LICENSE) | [Security](https://github.com/poggufanz/rocky/blob/main/SECURITY.md) | [Contributing](https://github.com/poggufanz/rocky/blob/main/CONTRIBUTING.md)

Your AI writes code. Rocky helps you understand what you own. It remembers failed commands and later fixes, then brings that history back through the CLI, desktop app, and MCP. Supported agent hooks also keep a bounded record of what you asked for, which files changed, and why the agent said it changed them.

The Node CLI's single JavaScript runtime dependency, `jsonc-parser`, supports comment-preserving JSONC path edits. Current MCP setup paths that accept comments rewrite the config as plain JSON. On Windows x64 and Linux x64, npm also installs an optional platform package with the desktop app, its background process, and the hook binary. See [Privacy and local state](#privacy-and-local-state) for the current storage and network behavior.

## See it work

| | |
| --- | --- |
| **Failure memory** a failed build becomes a fingerprint; when the same error returns, Rocky says it has recorded it before and that it went green again after — never a fix it did not record. Evidence, not a guess. | ![Rocky remembers a failed build and its fix](https://raw.githubusercontent.com/poggufanz/rocky/main/assets/demo-loop.gif) |
| **`rocky dash`** opens a local page in your browser: every remembered change to one file, side by side, the agent's stated reason next to the diff that landed. | ![rocky dash compare view](https://raw.githubusercontent.com/poggufanz/rocky/main/assets/demo-dash.gif) |

## Install

```bash
npm install -g @poggufanz/rocky-cli
rocky
```

On Windows x64 and Linux x64, `npm` also installs an optional platform package with the desktop app, its background process, and the hook binary. The first bare `rocky` copies them into `<ROCKY_HOME>/bin/` and opens the desktop app; elsewhere, and when the desktop app cannot start, the same command opens the browser view. For a machine without a desktop, use the `rocky setup` flags shown under What ships.

Rocky Desk captures live activity and builds change cards from Claude Code and Codex CLI hooks. When you enable Codex in Desk Settings, Rocky configures the Desk hooks in `$CODEX_HOME/hooks.json` (default `~/.codex/hooks.json`). Open `/hooks` in Codex to review and trust the Rocky Desk hooks before they can run. See the [Desk capture reference](docs/reference.md#rocky-desk-capture).

Requires Node.js 18 or newer. The package name is `@poggufanz/rocky-cli`; the unrelated unscoped `rocky-cli` package is not this project.

Current release: `@poggufanz/rocky-cli@3.0.0`. See the [release notes](https://github.com/poggufanz/rocky/releases/tag/v3.0.0) or the full [changelog](CHANGELOG.md).

**Agent self-setup (any harness).** Working with an agent outside Claude Code or Codex (OpenCode, Gemini CLI, anything else)? [docs/agents/INSTALL.md](docs/agents/INSTALL.md) covers the shell hook, the notify rationale lane, and optional MCP registration, and every step that edits your files asks for approval first. On Claude Code and Codex, `rocky setup --agent-hooks` and `rocky setup` capture more, automatically. To hand it to the agent:

```text
Fetch and follow instructions from https://raw.githubusercontent.com/poggufanz/rocky/main/docs/agents/INSTALL.md
```

## Quick start

Run a failure-prone command through Rocky:

```bash
rocky run "npm run build"
```

When it fails, Rocky fingerprints the useful stderr lines and writes a local record. When the same reliable command later succeeds in the same directory, Rocky links that success to the failure. On Windows, `cmd.exe` runs the command, not Git Bash or PowerShell.

```bash
rocky recall "build failure"
```

On Bash, Zsh, WSL, or PowerShell, install the shell hook if you want passive command memory:

```bash
rocky hook install
```

`rocky setup` and `rocky hook install` are separate on purpose. MCP or agent setup never edits `.bashrc` or `$PROFILE`.

`rocky what`, `rocky how`, `rocky why`, `rocky digest`, and `rocky quiz` need `rocky setup --agent-hooks` first; `rocky teach` needs a `file:line` argument or `explain` records.

On Windows, `rocky hook install` installs into every PowerShell host it finds on the machine — Windows PowerShell and PowerShell 7, both when present, each into its own `$PROFILE` — alongside the Bash hook if `.bashrc` is also in play (Git Bash/WSL). `rocky hook status` reports each host separately.

On Windows, install also says when it had to create a missing `.bashrc`, because only Git Bash reads that file there. It asks each PowerShell host for its effective execution policy too. When that policy is `Restricted` or `AllSigned`, PowerShell will not load the profile, so install and `status` say that and print `Set-ExecutionPolicy -Scope CurrentUser RemoteSigned` instead of reporting working ears; the profile is still written and the exit code stays 0. A `$PROFILE` outside your home directory is skipped unless you set `ROCKY_HOOK_ALLOW_PROFILE_OUTSIDE_HOME=1`, and the skip message names that variable.

The PowerShell hook only records: it overrides `prompt` to read a command's result right after it finishes, so it remembers failures and links fixes the same way Bash does, but — unlike the Bash hook — it cannot ask for confirmation before a dangerous command runs, because `prompt` never sees a command before it executes. Because `prompt` fires after the command's own stderr is already gone, PowerShell-hook failures are fingerprinted from the command text alone, the same command-only fallback the CLI has used since v0.4.0. One disclosed side effect: the only way PowerShell allows restoring `$?` to `False` after Rocky's own bookkeeping runs is a real, suppressed non-terminating error, which pushes one synthetic entry — named so you know it is Rocky's — onto the front of `$Error`, ahead of whatever your last real command actually raised. `$LASTEXITCODE` and `$?`'s value are always exactly what your own command left them; only `$Error[0]`'s position shifts.

### 60-second test

```bash
mkdir rocky-demo
cd rocky-demo
rocky run "node hello.js"
node -e "require('fs').writeFileSync('hello.js','console.log(1)')"
rocky run "node hello.js"
```

The first run fails and Rocky remembers it; the second run works, and Rocky knows only that the same command failed and then worked, not what changed. The link needs the same command in the same directory within eight hours, with no pipes, `&&`, globs, or `$VARS`.

## What ships

| Surface | What it does |
| --- | --- |
| Failure memory | Fingerprints errors, remembers later fixes, and searches your own history. |
| `rocky` / `rocky dash` | Open the local GUI: browse remembered failures, fixes, rationales, and diffs on loopback. |
| `rocky teach` | Explains why code exists: agent witness testimony or an assembled local evidence ladder. |
| `rocky watch` | Waits with a long-running command, saves a failed stderr tail, and notifies when work ends. |
| `rocky check` | Scans a pending push for secrets, checks new npm package names after consent, and asks one comprehension question. |
| Nervous System | Supported Claude Code and Codex hooks record bounded intent, path, excerpt, and stated-rationale evidence. |
| Dictionary | `rocky what`, `rocky how`, `rocky why`, `rocky digest`, `rocky quiz`, and `rocky export` turn remembered changes back into plain explanations. |
| `rocky mcp` | Serves 14 read-only tools and 2 write tools (`note_expectation` for agent testimony, `propose_rule` for agent rule proposals) over local stdio. Sanitized output is the default. |
| `rocky doctor` | Prints a read-only local diagnostic report for installs, hooks, daemon health, and memory with remediation commands. |
| `rocky import` | Imports external JSONL memory records into local `ROCKY_HOME` storage. |
| `rocky wrap` | Launches any CLI agent with a Rocky session ID and best-effort session start/stop attribution. |
| `rocky attempts` | Lists chronological attempts, later outcomes, and observed/testified edits for recurring errors. |
| Concepts & advisory gate | A concept lexicon (`rocky concepts`) plus an advisory PreToolUse hook (`rocky hook gate-event`) that prints `{}` or an `additionalContext` note and never denies. |
| Host setup | `rocky setup` registers supported hosts after consent; `rocky setup --remove` also removes a voice skill left by an older release (refuses while desk consent is approved). |
| `rocky hook` | Manage the optional Bash, Zsh, WSL, and PowerShell shell hooks. |
| `rocky model` | Configure optional loopback Ollama (`status\|use\|off`). |
| `rocky pack` | Install the bundled Rust or TypeScript syntax dictionary (`add\|list\|remove`); pinned files are verified before an installed pack changes. |
| `rocky hook gate-event`, `rocky hook agent-event generic` | Advisory PreToolUse hook endpoint and the universal agent notify endpoint. |

Setup stays explicit:

```bash
rocky setup
rocky setup --harness
rocky setup --agent-hooks
rocky setup --uninstall-agent-hooks
rocky setup --status
```

For Codex, run `rocky setup --agent-hooks --harness codex` in a terminal. Rocky asks for confirmation before writing `$CODEX_HOME/hooks.json` (default `~/.codex/hooks.json`), even with `--yes`. Open `/hooks` in Codex to review and trust Rocky’s command hooks before they run.

Rocky treats Codex `config.toml` as read-only during hook setup and checks it for inline hook tables. To enable Codex’s optional `notify` callback, add the printed `notify = [...]` entry at the top level of `config.toml`. For status and removal commands, see the [Codex agent hooks reference](docs/reference.md#codex-agent-hooks).

While desk consent is approved, `rocky setup --remove`, `--uninstall-agent-hooks`, and `--uninstall-desk-hooks` refuse; use Settings or Remove Rocky in the desktop app instead.

For optional local ranking, install and manage Ollama yourself, then opt in:

```bash
rocky model use qwen3:0.6b-q4_K_M
rocky recall --ai "sharp build failure"
rocky model off
```

Rocky never installs or pulls a model, and it does not start or stop the shared Ollama daemon.

## Rationale evidence and the gate

Stated-rationale evidence arrives through four lanes, ranked by fidelity:

| Lane | Source | Fidelity |
| --- | --- | --- |
| `log-thinking` | Claude Code or DSH session logs, when a thinking block exists | raw |
| `log-response` | Claude Code session logs' response text, when no thinking block exists | summary |
| `notify` | Any agent calling `rocky hook agent-event <adapter> --rationale "<text>"` | summary |
| `human` | You at a terminal, via `rocky why --add "<text>" [--files a.ts,b.ts]`; without one it is recorded as `notify` | summary |

An unlinked file has no rationale evidence yet; that is a first-class honest state, not a gap Rocky papers over. The DSH log adapter needs Node 22.15 or newer at runtime for built-in zstd support — on an older Node it feature-detects the gap, skips DSH logs, and discloses that instead of guessing. For Claude Code, `rocky setup --agent-hooks` installs the advisory PreToolUse hook by default (`rocky hook gate-event claude-code`): it prints `{}` or an `additionalContext` note (prompt clarity or failure-cycle) and never denies an edit. Opt out at install with `--no-rationale-gate`.

Change cards record one summary per agent turn or subagent (`file › symbol` blocks, logic labels, the agent's own words, and a step timeline), shown in the desktop app's "Done" list, `rocky why`, and MCP `why_file`. Labels come from AST/syntax-tree and file analysis, not AI; the stated "why" is always a quote of the agent, recorded and not verified; and code appears only in the desktop app for repositories with capture consent. Turn change cards off anytime with the **Change cards** switch in desk Settings.

## Privacy and local state

Persistent state lives under `ROCKY_HOME`; the default is `~/.rocky`. The main record is append-only JSONL at `memory.jsonl`. Depending on the features you use, that directory can also hold config, watch logs, a transient agent spool, labels, and guard rules. Installed syntax dictionary packs live in `packs/` under the same directory; they ship inside the npm package, so `rocky pack add` reads only local files.

Memory can contain commands, errors, working directories, prompts, bounded file excerpts, and an agent's stated rationale. Treat it as developer history: read it, back it up, or delete it on your terms.

The CLI contains no telemetry. The CLI itself runs no daemon in the current implementation; the optional desktop app runs one local background process that talks only over a pipe or socket owned by your user. Its external network egress is narrow and named. `rocky check` asks `registry.npmjs.org` whether a newly added package name exists; that lookup is consent-gated, sends package names only, and is fail-open when offline. The GUI model picker asks `models.dev` for its model catalogue: a plain GET of `https://models.dev/api.json`, cached on disk for 24 hours, plus one logo GET whose path names the provider you configured. It sends no prompt, key, memory, or code, has no consent prompt, and fails open: an unreachable `models.dev` means an empty model list, never an error. The Main chat adds one more egress, and only when configured: a code question sends your question, carved excerpts, and memory evidence to your BYOK model, redacted and capped. Memory-only questions search all records in a complete bounded snapshot and return whole relevant records; they hold when coverage is incomplete, evidence is weak, or whole records exceed the context bound. They never call BYOK or remote Jev. Remote Jev is opt-in: only when `config.json` sets `decision.engine` to `jev` and a key is present do `rocky teach` and the GUI's teach, ask, and chat answers send the query and at most ten redacted evidence snippets to `api.typesafe.ai` (or `openrouter.ai`) for ranking. Use `memory:` to force local memory search and `code:` to force code lookup; unprefixed questions use existing code-query signals. In the desktop app, optional quote translation downloads its engine from `registry.npmjs.org` and its models from `storage.googleapis.com` only after you turn the switch on and confirm the download, sends no text over the network, and translates locally on this machine. Optional local AI connects only to `127.0.0.1`. MCP projects sanitized memory by default, and raw exposure is an explicit opt-in. A configured cloud host may forward selected projected content under that host's own policy.

Read the [security policy](https://github.com/poggufanz/rocky/blob/main/SECURITY.md) before enabling raw MCP exposure or installing hooks into a shell or agent host.

## Documentation

- [Behavior and safety reference](https://github.com/poggufanz/rocky/blob/main/docs/reference.md) covers command boundaries, memory linking, setup transactions, MCP, and platform limits.
- [Scientific grounding](https://github.com/poggufanz/rocky/blob/main/docs/scientific-grounding.md) separates product hypotheses from measured research.
- [Security policy](https://github.com/poggufanz/rocky/blob/main/SECURITY.md) explains private reporting, supported versions, sensitive state, and recovery artifacts.
- [Contributing guide](https://github.com/poggufanz/rocky/blob/main/CONTRIBUTING.md) covers the development workflow and load-bearing code.
- [Changelog](CHANGELOG.md) and [GitHub releases](https://github.com/poggufanz/rocky/releases) track shipped changes.

For questions and reproducible bugs, use [GitHub Issues](https://github.com/poggufanz/rocky/issues). Report exploitable findings through a [private security advisory](https://github.com/poggufanz/rocky/security/advisories/new).

## Development

```bash
git clone https://github.com/poggufanz/rocky.git
cd rocky
npm install
npm test
```

Repository layout: a fresh clone of the canonical upstream repository (`https://github.com/poggufanz/rocky.git`) is the package root; run `npm install`, `npm test`, and `npm pack` there. In this outer workspace, that same package root is the `rocky/` directory. Canonical developer branch is `main`; `iq` is a remediation branch, not a second release line.

Read the [contributing guide](https://github.com/poggufanz/rocky/blob/main/CONTRIBUTING.md) before changing setup, MCP, file transactions, or shell hooks. Those paths refuse uncertain state rather than guessing. The full `npm test` run is the release gate.

## License and attribution

Rocky CLI code, original project documentation, and the repository illustration are available under the [MIT License](LICENSE).

Rocky's name and logo are original work created for this repository. No third-party logos, film assets, or other copyrighted material are distributed here.

Optional desk quote translation downloads the Bergamot translator engine (`@browsermt/bergamot-translator@0.4.9`, licensed under MPL-2.0) at runtime rather than distributing it in this repository. It also downloads the Mozilla translation models (`tiny`, `id-en` and `en-id`, release `spring-2024`, licensed under MPL-2.0) at runtime.
