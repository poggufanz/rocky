# Security policy

Rocky edits files people care about. It writes a managed block into `~/.bashrc`, registers itself in AI host configurations, and keeps a memory file of your command failures. That makes a few classes of bug more serious here than the size of the project suggests.

## Reporting a vulnerability

Report privately through a [GitHub security advisory](https://github.com/poggufanz/rocky/security/advisories/new). Only repository maintainers can read the draft report.

Please don't open a public issue for anything that could be exploited before there's a fix.

Include what you did, what happened, and what you expected. A short reproduction beats a long description. If the bug involves a specific host version, say which one, since the Codex and Claude Code adapters gate on exact versions and behave differently across them.

This is a one-person side project, not a funded product. Expect a first reply within about a week, and please don't expect a bounty. Credit in the advisory and the release notes is yours if you want it.

## Supported versions

| Version | Supported |
| --- | --- |
| 3.0.0 | Yes |
| 2.0.0 | No |
| 1.1.0 | No |
| 1.0.1 | No |
| 1.0.0 | No |
| 0.8.0 | No |
| 0.7.6 | No |
| 0.7.5 | No |
| 0.7.4 | No |
| 0.7.3 | No |
| 0.7.2 | No |
| 0.7.1 | No |
| 0.7.0 | No |
| 0.6.0 | No |
| 0.5.5 | No |
| 0.5.4 | No |
| 0.5.3 | No |
| 0.5.2 | No |
| 0.5.1 | No |
| 0.5.0 | No |
| 0.3.0 | No |
| 0.2.1-beta.1 | No |
| 0.2.1-beta.0 | No |
| earlier | No |

Only the current release gets fixes. Anything published before it is superseded.

Note that `@poggufanz/rocky-cli` is the only package this project publishes. The unscoped `rocky-cli` on npm belongs to someone else and has nothing to do with this project.

## What Rocky touches

Knowing the blast radius helps you judge whether something you found matters.

Rocky's local state lives under `ROCKY_HOME`, or `~/.rocky` by default. It can include `memory.jsonl`, config, watch logs, a transient agent spool, labels, hook assets, and guard rules. `memory.jsonl` is append-only, private where the platform supports POSIX modes, and not encrypted. Rocky does not make an automatic backup of it; use `rocky export` or your normal backup tooling if you need another copy.

`rocky hook install` and a consented `rocky setup --auto` are the only setup routes that add a managed block to `~/.bashrc`; plain `rocky setup` never edits shell configuration. A `.bashrc` write keeps the previous bytes, when they exist, in a sibling transaction directory under your home directory. Completed transactions prune older completed copies, while pending or ambiguous recovery artifacts are retained. `rocky hook status` does not edit the managed block, but it can settle an interrupted transaction and restore `.bashrc`.

Host recovery behavior is deliberately host-specific:

- Codex replacement or removal saves the prior Rocky MCP entry, not the full TOML file, under `~/.rocky-setup-recovery/`. A verified replacement removes that copy; a successful removal retains it as a manual undo. An initial add has no prior entry to save.
- Claude Desktop keeps a full timestamped sibling backup of an existing config and also uses a conditional-write transaction. Those timestamped backups are not automatically pruned.
- Claude Code MCP automation in the interactive setup flow is inactive in this release and normally returns manual instructions before publishing a config change; `rocky setup --auto` writes Claude Code's MCP config only under the consent record.
- Claude Code hook setup keeps a full copy of the `settings.json` it replaced in `.settings.json.transaction-*/displaced`, inside the Claude config directory (`$CLAUDE_CONFIG_DIR`, or `~/.claude` when that variable is unset). Only the latest completed copy is kept. The copy can include secrets the settings file held, such as credentials under `env`. Setup reports the copy only when its bytes differ from what setup read, so a normal install or uninstall leaves it without a notice.
- Removing a legacy managed voice skill with `rocky setup --remove` moves the old directory into that host's `.rocky/backups/voice-skills/` area. Those backups are not automatically pruned.

`rocky setup --auto` writes only after a recorded consent, and only to the targets it names on each run:

- Claude Code's `settings.json` and `.claude.json`, one pair per config directory the harness was found at.
- The MCP configs for OpenCode, Gemini CLI, Copilot CLI, Cursor, Antigravity, and Pi with `pi-mcp-adapter`. Desk auto-setup reads Codex's `config.toml` to detect hook conflicts.
- Hook settings for Codex, Gemini CLI, Cursor, and Antigravity, and Copilot CLI's `hooks/rocky.json`.
- OpenCode's `plugins/rocky-opencode.js` and the `extensions/rocky.ts` file for each enabled Pi or oh-my-pi profile. Rocky stores a SHA-256 ownership receipt under `<ROCKY_HOME>/setup/plugins/<harness>/` and checks it before replacing or removing the managed file.
- The Bash rc file, each PowerShell profile the hook installer edits, and the hook assets it installs under `ROCKY_HOME`.
- `<ROCKY_HOME>/setup/consent.json` and `<ROCKY_HOME>/setup/expected.json`.

Any bare `rocky` or `rocky setup`, including `--auto`, records the CLI location in `<ROCKY_HOME>/bin/cli.json` when it runs from a package install whose entry ends in `node_modules/@poggufanz/rocky-cli/dist/index.js`; that record is not consent-gated.

With consent, setup can create Copilot CLI's `hooks/` directory inside its profile and Antigravity's `~/.gemini/config/` when `~/.gemini/` exists. Installing the OpenCode plugin or a Pi or oh-my-pi extension can also create missing parent directories. For example, enabling Pi after Rocky detects its executable can create the entire `~/.pi/agent/extensions/` tree.

Rocky checks that a reported config location is a canonical absolute path, resolves to itself inside your home directory, and meets the profile rules for that harness. When the `config-dir` action rejects a new location under approved consent, it puts the reason in the JSON result's `notes` and returns the usual target inspection. It does not save the rejected location. During removal, Rocky deletes owned entries and their retained recovery copies. A copy beside a refused target stays available for manual recovery.

When the Claude Code `SessionStart` hook is installed via `rocky setup --agent-hooks` or `rocky setup --auto`, each session start appends one line, `export ROCKY_AGENT_SESSION='<id>'`, to the file named by `$CLAUDE_ENV_FILE`, which Claude Code sources before its Bash tool commands (prepending a newline if an existing non-empty file does not end in LF). Rocky writes only ids matching `^[A-Za-z0-9][A-Za-z0-9_-]{0,127}$`, requires the path to be absolute and free of control characters, checks that any existing target is a regular file, creates no directory, and never rewrites or removes other lines in the file.

The same hook can add rules to the session, only after `rocky hook session-rules on` (a `session-rules-on` marker under `<ROCKY_HOME>`) or `ROCKY_SESSION_RULES=on`. It adds at most 1,200 bytes, redacted like MCP output: reasons a person recorded or accepted, and `.rocky/invariants.md` from the current repository. In a repository you did not write, that file is someone else's text, as `CLAUDE.md` is; it gets its own heading and is not presented as your rule. Agent notes and proposals in memory are never added until you accept them. Rocky cannot tell who edited `.rocky/invariants.md`, so an agent that writes that file directly does reach the next session, under the repository's heading. `why --add`, the status commands, and `invariants --promote` treat a call without a terminal as not coming from you, which stops an agent whose commands run without a terminal from approving itself by accident. It does not stop an agent that is given a real terminal without `ROCKY_AGENT_SESSION` set, a program that fakes a terminal, or one that edits `memory.jsonl` as your user. Two older routes still count as you: a note that `why --add` stored without a terminal before this check existed, and records marked as yours in a file you load with `rocky import --apply`. Run `rocky hook session-rules status` in a repository to see which rules a session would get, and import only files you trust.

`rocky setup --agent-hooks` and `rocky setup --auto` also write two Claude Code tool-result hook groups (`PostToolUseFailure` with matcher `Bash|PowerShell`, sync, `timeout: 5`, and `PostToolUse` with matcher `Bash|PowerShell`, `async: true`) calling `rocky hook tool-result claude-code`, and desk hook retirement keeps them. On `PostToolUseFailure`, the hook receives Claude Code's tool `error` text, which holds combined stdout and stderr (up to a `1 MiB` stdin cap; over-cap or unreadable input is dropped). Rocky does not store full tool output: only the bounded, redacted excerpt (at most 4 lines), normalized signature, and fingerprint are stored in `memory.jsonl` — the same as `rocky run` — alongside the bounded, redacted command, working directory, exit code, and validated `agent` ids (`session`, and optional `agentId` and `toolUseId`). On `PostToolUse`, the hook stores no tool output and, when `~/.rocky/pending` exists, runs standard fix linking using only the bounded, redacted command, working directory, and validated `agent` ids (under the shared session compatibility rule: unstamped failures remain eligible, while differing `session` values or two differing `agentId` values are excluded). Commands wrapped in `rocky run` or `rocky watch`, undecidable command forms, interrupts, background calls, missing or zero exit-code headers, and failures already recorded by the shell hook (`origin: "hook"`) for the same reliable command identity and directory within `5 s` are skipped. The hook waits at most `1 s` for the memory lock, writes nothing on a busy lock or an unreadable recent window, always prints `{}`, and exits `0` on valid invocations.

The desktop app's Settings can switch each harness and the shell hook off or on, reinstall, change a repo's capture decision, and remove Rocky. "Remove Rocky" asks twice. The desk then removes its own autostart entry and runs `rocky setup --auto remove --json`, which records `removed` consent and removes every Rocky entry from the harness configs and shell profiles. It prunes the recovery copies Rocky retained, except the copy beside a path it refused to touch; that copy stays for manual recovery. It then shows the Rocky home path and the `npm uninstall -g @poggufanz/rocky-cli` command, and quits. Under `<ROCKY_HOME>`, removal updates `setup/consent.json` (now `removed`) and `setup/expected.json` (emptied of file expectations), and deletes all change cards under `desk/cards/`, top-level `*.json` files in `desk/spool/`, and quarantined spool files under `desk/spool/bad/`. The hook scripts it installed there stay, inert once the profile blocks are gone; memory, journal, Listening data, and desk settings, logs, history, and marker files are untouched. Delete the directory yourself to erase them. Apart from its log (`desk/rocky-desk.log`), its single-instance lock file, its notification icon files, and its OS notification registration, the desk writes only its autostart entry and `<ROCKY_HOME>/desk/notified.json`, a list of the notices it already showed. It never writes agent configs, shell profiles, consent records, or the Listening store; Node does.

The desktop app's background process can repair Rocky's own entries after you approve the consent record (`state` `approved` in `<ROCKY_HOME>/setup/consent.json`). Without that approval it starts no repair and no config-directory discovery; a request you make from the desk still runs Node, which applies its own consent check. One Node run is not gated on consent: once the CLI record points at a Node and an entry that exist, the process runs `node <entry> setup --auto repo status <root> --json` once per daemon run for each repo root a session started in, to read that repo's capture decision. That run writes nothing. When it finds an entry missing, it runs `node <entry> setup --auto … --json`, taking `node` and `entry` from `<ROCKY_HOME>/bin/cli.json`, as separate arguments, with no shell, and with no console window on Windows. The process reads the guarded files only to look for Rocky's bytes; it parses and writes no agent config itself. Node repairs only entries Node already owns, under the same checks as any `rocky setup --auto` run. Its log lines name the kind of job and give counts; a failure line adds a fixed error text or a Node exit code. They never carry paths or config text.

While consent is approved, the background process restores Rocky entries that something else removed. Rocky's own removal paths record the decision first: `rocky hook uninstall` and the desk switches update consent, Remove Rocky records `removed` consent, and `rocky setup --remove`, `--uninstall-agent-hooks` and `--uninstall-desk-hooks` refuse while consent is approved. The background process runs exactly the `node` and entry named in `<ROCKY_HOME>/bin/cli.json`, which the CLI writes; anyone who can write the Rocky home can change what it runs.

The same background process also captures Listening history, but only for repos you consented to. While a repo has a recorded grant, or a session runs in a linked worktree of such a repo, it runs `node <entry> listen collect --stdio`, taking `node` and `entry` from `<ROCKY_HOME>/bin/cli.json`, as separate arguments, with no shell, with no console window on Windows, and with stderr discarded. With no consented repo and no such session it runs nothing. It talks to that process in JSON lines over stdin and stdout, and neither side opens a network connection. From `<ROCKY_HOME>/listening/` it reads `repo-consents.json` and, for consented repos when building change cards or serving diffs, reads `events.jsonl` and snapshot objects read-only; Node alone writes the Listening store and the collector lease. It watches each repo it captures (the consented repos and any allowed session root, not the targets of symlinks) for change events, ignoring `.git/` and its own Rocky home, only to know when to ask for a reconcile; it reads no file content itself. Its log lines name events and give counts. They never carry a repo path, a Node note, or error text from the capture process. Capture keeps the store format, redaction, and disk budget that `rocky dash` capture has.

Once per shell, `rocky-hook shell-env` checks eight variables for harness config paths. They are `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `OPENCODE_CONFIG`, `PI_AGENT_DIR`, `OMP_HOME`, `GEMINI_SETTINGS`, `COPILOT_HOME`, and `CURSOR_HOME`. It writes set, non-empty values of at most 4096 bytes each to the local spool under `<ROCKY_HOME>/desk/spool/`. When writing a Desk hook record, `rocky-hook` also copies the qualifying value for that record's harness into `config_dir`. Node validates a reported config location before accepting it for setup.

For `UserPromptSubmit`, the hook also captures the prompt (up to a 16 KiB scan limit): redacted first, with control characters other than newline and tab turned into spaces, and cut to 1,000 characters. That prompt-bearing event passes through the spool file until the background process reads it; the background process strips `prompt` from the event before writing `desk/history/`, so the live `AgentStatus.prompt` field is never written to desk history/status files (though its source text passes through the spool file and may be stored in a change card under `<ROCKY_HOME>/desk/cards/` while change cards are on). Live `AgentStatus.prompt` text in daemon memory is sent to the desk over the local pipe, and while switched off, no prompt is kept or shown (turning Change cards off clears held prompts and drops any incoming or already-spooled prompts on ingest). A spool file the background process cannot parse is moved to `<ROCKY_HOME>/desk/spool/bad/` (at most 100 files are kept), and it can still hold a recorded prompt from before change cards were turned off. While `<ROCKY_HOME>/desk/cards-off` exists, the hook records no new prompt.

Change cards live locally in `<ROCKY_HOME>/desk/cards/`, one file per repo (chosen by session root; linked worktrees keep separate files, and sessions outside Git use `_none.jsonl`), holding the stored prompt, the agent's quoted words (read from validated transcripts under Claude Code's `projects/` directory), SHA-256 object IDs, and labels, with no stored code. Code is read from the Listening store only for consented repos—both when the background card worker reads before/after objects to compute change facts and when serving desk snippets or diffs—and is never stored in card files. `rocky why` reads those local card files and displays timestamps, agent types, the first line of the user's own prompt, change labels, and quoted agent words with no source code; over local stdio, MCP `why_file` exposes the first line of the user's own prompt (up to 200 characters), the agent's quoted words (up to 500 characters), allowlisted change labels (literal `before`, `after`, and `version` label arguments are never returned under either `sanitized` or `raw` exposure), and attribution metadata (never source code, object hashes, tool call IDs, or step timelines) to the local host—a configured cloud host may forward projected MCP responses under that host's own policy. Turning off the **Change cards** switch in desk Settings (creating `<ROCKY_HOME>/desk/cards-off`) stops new prompt recording by the hook, clears held live prompts from daemon memory and connected desks, drops any incoming or already-spooled prompts, and stops new card building: while switched off, no prompt is kept or shown. Purging a repo's capture (`rocky setup --repo <path> --purge-capture` or desk Settings) deletes `<ROCKY_HOME>/desk/cards/<repo id>.jsonl`. Purging also removes the repo's blocks from every other card log (`_none.jsonl` and other repos' logs) and drops any card left with no blocks. Cards from other sessions that also touched other files are kept, with their prompt and quotes, minus the purged repo's blocks. Cards from other sessions whose blocks are all outside the repo are kept unchanged, so their prompt or step text can still mention the repo's path; no code from the repo is in them. Blocks under a nested repo or linked worktree inside the purged folder keep their cards. Other logs are scrubbed only for a path Rocky knew as a repo and that is not a filesystem, drive or share root and does not equal or contain your home folder or the Rocky home; otherwise they are left alone and the CLI says so. Lines the purge cannot parse are kept unchanged, and a log with such a line that contains the repo's path is reported as incomplete. If some log could not be changed, the CLI says so and the purge can be run again. Remove Rocky (and `rocky setup --auto remove --json`) deletes all cards under `<ROCKY_HOME>/desk/cards/`, all top-level `*.json` files under `<ROCKY_HOME>/desk/spool/`, and all quarantined spool files under `<ROCKY_HOME>/desk/spool/bad/`.

On Windows x64 and Linux x64, when a desktop session exists and the optional platform package is installed, a bare `rocky` also copies `rockyd`, `rocky-desk`, and `rocky-hook` from that package into `<ROCKY_HOME>/bin/`. Headless sessions and other platforms copy nothing. That copy is not consent-gated either. Rocky's binaries open no network connection: the desk and its daemon speak over a pipe or socket owned by your user.

These artifacts can contain sensitive host configuration and are not encrypted. Changing `ROCKY_HOME` does not relocate `.bashrc`, host configuration, or their recovery artifacts.

Rocky's own code contains no telemetry. Its non-loopback network traffic is narrow and named. `rocky check` looks up eligible package names at registry.npmjs.org: package names only, no versions or paths, after consent, with no redirects, and fail-open on every result except a definitive 404. The GUI model picker asks models.dev for its model catalogue: a plain GET of https://models.dev/api.json, cached on disk for 24 hours, plus one logo GET whose path names the provider you configured. It sends no prompt, key, memory, or code, has no consent prompt, and fails open, so an unreachable models.dev means an empty model list, never an error. The GUI Main chat adds one more path, and only when a BYOK model is configured: a code question sends the redacted, capped question, carved excerpts, and memory evidence to that model, while a memory-only question sends nothing. MCP runs over local stdio and projects sanitized memory by default. Its sole write tool, `note_expectation`, stores redacted agent testimony in local memory. Set `ROCKY_MCP_WRITE=off` or create `<ROCKY_HOME>/mcp-write-off` to disable it. Raw exposure is an explicit opt-in. A host you launch or configure may apply its own network and data policy, so review that host before sharing raw fields.

Git diff correlation (`rocky why --diff`, `rocky how --diff`, and MCP `why_file`) executes local read-only `git` subprocesses. Subprocesses are invoked with `shell: false`, bounded by a strict 5-second timeout, and capped at a maximum 32 KB buffer. Diff output passes through automatic secret and credential scrubbing (`redactSecretsAtBoundary`) before being displayed or exposed over MCP, and falls back safely when git is unavailable.

Optional AI features talk only to an Ollama service you run yourself, over loopback at `127.0.0.1`. Rocky never installs, starts, stops, or pulls a model.

## What counts as a vulnerability here

Anything that makes Rocky write outside the paths above, or mutate a host configuration without the consent it claims to require.

Anything that makes Rocky report success it hasn't proved, or print a path it hasn't verified. Rocky's guards are built so that when it can't prove something it refuses and says so. A message that overstates what happened is a real bug in this project, not a cosmetic one, because people act on those messages.

Anything that leaks file contents, credentials, or environment values into Rocky's output, its memory file, git diff projections, or a message shown to a host.

Anything that gets a substituted file accepted as the original, including same-path replacement, a same-bytes file at a different inode, symlink or hard-link tricks, or a race between when Rocky checks a file and when it uses it.

Anything that makes the sanitized MCP projection reveal fields that raw exposure was supposed to gate, or allows unscrubbed credentials to pass through git diff outputs.

## What doesn't count

Rocky refusing to act and telling you to do something manually is the designed behavior when it can't prove a state is safe. Claude Code MCP automation currently ends that way, and other host adapters can do the same when provenance or file state is uncertain.

The documented recovery artifacts are working as designed. If you think the design is wrong, that's a worthwhile discussion for a public issue rather than a private advisory.

Findings that require an attacker who already has write access to your home directory are usually out of scope, since at that point they don't need Rocky. If you have a specific escalation in mind, report it anyway and explain the path.

## Fixes

Security fixes go out as a new patch version, with an advisory describing what was wrong and what an affected user should check. If a fix requires you to inspect or remove something on disk, the advisory will name the exact path.
