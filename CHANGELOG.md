# Changelog

Notable changes per release. Dates are the release date.

## Unreleased

### Changed

- `rocky why --add` run without a terminal records an unreviewed candidate instead of a rule stated by you, and prints the `rocky why --accept <id>` command that makes it yours. `--accept`, `--retire`, `--supersede`, and `rocky invariants --promote` need a terminal too, even with `--yes`; Rocky Desk keeps working once its `rockyd` is updated. Scripts that piped into `why --add` need that extra step.
- Rocky's MCP instructions tell agents to follow the active rules you recorded or accepted for the repository over its documents, and to put what the user asks for first. This includes notes stored before this release, when `why --add` without a terminal still counted as you. Everything else in memory is still called untrusted. An owner rule that names no file no longer carries `anchorStatus: "unanchored"` in `search_knowledge` and `fetch_record`.
- A reason you accept appears in the `search_knowledge({})` overview even when it names no file.

### Added

- `rocky hook session-rules on|off|status`, off by default. When on, a Claude Code session starts with the rules you recorded or accepted and the rules in `.rocky/invariants.md`, at most 1,200 bytes. `on` and `status` print them for the current directory. Agent proposals are never included, and a rule whose code changed is counted, not shown.

## 3.0.0 — 2026-12-25

### Breaking changes

- Breaking: The PreToolUse hook (`rocky hook gate-event`) is now advisory-only: it emits `additionalContext` notes and never denies edits. `ROCKY_GATE_MODE`, `ROCKY_RATIONALE_GATE`, and `ROCKY_GATE_OVERRIDE` are removed.
- Breaking: The Rocky Desk and `rockyd` pipe protocol is now version 11 (covering Knowledge Explorer, Desk config, syntax packs, two-lane Inbox attention router, quote translation, earlier attempts, and change cards). Desk and daemon binaries from different versions refuse each other, so update them together.
- Breaking: Existing Claude Code installs must rerun `rocky setup --agent-hooks` or `rocky setup --auto` to install the `SessionStart` and `PostToolUse`/`PostToolUseFailure` tool-result hook groups (older installs report as `stale` or `absent` until updated).
- Breaking: `rocky mcp` now serves 16 tools (14 read-only tools plus 2 write tools: `note_expectation` and `propose_rule`). Hosts that pin the MCP tool list must refresh it.
- Breaking: `@poggufanz/rocky-cli` now carries one JavaScript runtime dependency (`jsonc-parser@3.3.1`) for comment-preserving JSONC edits.

### Highlights since v2.0.0

- `rocky doctor` adds a read-only local diagnostic report covering install state, hooks, daemon health, and memory coverage, with concrete remediation commands (PR #193).
- `rocky recall` and `rocky search` add shared query filters (such as directory, time window, and origin) and `--json` output (PR #194).
- Native Zsh shell hook support joins Bash, WSL, and PowerShell behind a shared shell adapter interface (PR #195).
- `rocky import` adds a native JSONL import command for bringing external memory records into `ROCKY_HOME` (PR #196).
- `<private>` exclusion tags are stripped in the shared redactor and during hook ingestion so private blocks are never recorded (PR #197).
- Rocky Desk human-readable presentation, repository grouping, inline two-step confirmations across Settings, Connections, and Inbox, repo banner state hashing and virtualized remeasurement, and UI polish (PR #198).
- Memory retention and retrieval follow moved files and renamed symbols in search, accept `propose_rule` batches of up to three rules with per-rule validation, hide replaced agent proposals in favor of their replacements, and list owner-written rules first in the repository overview (PR #199, PR #200, PR #201).

### Detailed changes

- Rocky Desk updates its shell and appearance. New Light and Dark palettes pair with an Auto theme setting that follows the OS appearance until a theme is chosen, and tooltips invert against the active palette. A top bar, far-left icon rail, and collapsible repository and agent sidebar frame the workspace (the sidebar stays hidden on Settings), with a subbar holding the scope title and page controls; on narrow windows the Activity search and filters move into the feed and the Timeline switches move above the chart. Activity groups rows into **All**, **Live**, **Failed**, and **Done** filters (keeping rows that need you first inside **Live**), adds a two-hour activity bar above the feed, and shows selected details in a floating evidence card with grouped file diff buttons, a **Recorded by Rocky** box, and a file and event count footer. The first-use consent screen uses a two-column layout pairing local setup scope with a static example preview on windows 820 px and wider, and shows the setup column alone on narrower windows. Timeline moves its session label, time-window and mode switches, and legend button into the subbar and highlights files changed by more than one agent. An animated dither backdrop sits behind the workspace and consent preview and pauses whenever the window is hidden, unfocused, or, on Windows, OS reduced motion is on.

- Rocky Desk keeps long commands and Timeline errors readable on one line, showing as much text as fits before the ellipsis. The Flow caption fits on one line, status pills fit their text, and Turn steps has a spaced header and readable step labels. Failed steps show a diagonal cross. The theme toggle and Codex use monochrome icons. The inspector's Timeline aligns with the other sections and displays commands as inline code. Card, Block Diff, and Connections dialogs each have one header with a single Close button.

- Rocky Desk accessibility and stability fixes. Interactive controls get borders with at least 3:1 contrast, visible keyboard focus rings, larger hit targets, and a focus trap inside modals. Startup no longer blocks on the daemon connection, a banner reports a lost connection while Desk reconnects, and the first-use consent screen can retry a failed setup. Settings no longer offers **Show inspector**, removing translation asks for confirmation, and the repository banner's busy label covers only the repository it belongs to. Animations stop when the system asks for reduced motion, and the window keeps a minimum size.

- Rocky Desk's live syntax note now says what a Rust path on the added line points at in the repo: an **In repo** row gives the definition's kind and `path:line`, and an **Item** row gives the called item's `impl` owner, location, and the first sentence of its `///` doc comment, quoted and labeled as quoted. A glob import marks each row possible, a definition read from another file rather than the captured edit is labeled as read from the working tree, and an ambiguous, external, not-found, or budget-stopped lookup says so plainly. Relation rows appear only when the installed pack explains the path concept they belong to.

- Rocky Desk shows one live syntax note on the running activity row while an agent edits: the added line with its file and line number, and one row per concept the installed pack explains, with the best practice revealed on click. Close hides the note and keeps automatic notes quiet for the rest of that turn. Notes appear only while the Desk window is visible, never take focus, stop after 2 per turn, wait at least 60 s between automatic notes, and stop after 8 in a rolling hour; a concept is sent at most once per UTC day. A new **Syntax notes while agents edit** switch in Desk Settings turns them off.

- Rocky Desk records what it presented in the local, append-only `<ROCKY_HOME>/syntax/exposure.jsonl` log, separate from `memory.jsonl`. One JSON object per line carries `v`, `ts`, `kind` (`shown`, `revealed`, or `closed`), `mode` (`explain` or `recall`), `pack`, and `concepts`; the log holds no code text, file paths, path or symbol names, card ids, or note ids, and never leaves the machine. Startup reads at most the newest 1 MiB, and a write error only adds one log line without stopping notes.

- When a concept's most recent `shown` line is at least 24 hours old and the installed pack carries its question, the next live note asks it first: **Try to recall · local · pack** `<id>@<version>`, the file and line, the code line, and the question, with a **Show answer** control. Revealing replaces the control with the existing concept and relation rows. The first such concept in note order is asked, a pack without a question keeps the explanation, and a click is never treated as mastery. Desk reports the mode it actually drew, so a fallback to the explanation is logged as `explain`.

The desk pipe protocol is now 8. A desk and a daemon from different versions refuse each other, so update them together.

- `rocky pack add <id>`, `rocky pack list`, and `rocky pack remove <id>` install and manage the bundled syntax dictionary packs for Rust and TypeScript under `ROCKY_HOME/packs`. Pinned versions verify both JSON files against `packs/packs.lock.json` before an installed version changes, stage the replacement beside the active version, and write the schema-1 `installed.json` marker through a temp file and rename; `rockyd` repeats the pin check at load. `--from <dir>` installs a local `manifest.json` and `concepts.json` as an unpinned `dev` pack and keeps the source manifest. Installs read only the copy inside the npm package and reach no network.
- `rocky wrap [--harness <name>] -- <cmd> [args...]` launches any CLI agent with its terminal streams and exit status preserved. It gives the child a Rocky session ID for `rocky run` attribution and sends best-effort session start and stop events when the Desk hook binary is available. Tool activity and rationale require a supported capture integration or explicit reporting.
- Managed JSON hooks broaden Desk capture to Gemini CLI, Cursor, Copilot CLI, and Antigravity. Copilot CLI and VS Code Local share repository-hook handling. Gemini CLI 0.49.0 has a live hook fixture captured with offline model replay. The other new JSON hook adapters rely on fixture-based tests and available read-only probes.
- Managed OpenCode plugins support both loader APIs, and Pi and oh-my-pi use managed extensions. The integrations have automated coverage. Live host capture remains unverified. Pi MCP registration requires `pi-mcp-adapter`. New Desk setup targets that await verification require explicit enablement in Desk Settings.

- Rocky Desk captures Codex activity through managed `hooks.json` hooks. After setup, open `/hooks` in Codex to review and trust them.

Desk change card detail adds an **Earlier attempts** section: after the card opens, the daemon runs `rocky attempts --card <id> --json` in the background (2 s limit) and shows up to five rows with date, outcome, and observed files, ending with `Rocky records order, not cause.` The detail never waits for it; a slow or failed lookup leaves the section hidden. Results are cached per card revision. The new message bumps the desk pipe protocol to 6 (older desks see a version mismatch, so the desk and daemon must be updated together).

- `rocky stats --attempts [--json]` adds a read-only report on the prior-attempts note study, with outcome numbers hidden until the study stops.

Opt-in fix-touch note in the edit gate (`fixtouch-on`), read from a derived cache rebuilt after confirmed fixes.

`rocky mcp` adds `note_expectation`, an opt-out write tool that records an agent's stated expectation before rerunning a command. Rocky redacts the note and optional expected command before storing them locally and links the note to a recent failure in the same directory when one is available. `rocky attempts` and MCP `attempt_history` show linked expectations alongside any later matching run Rocky recorded. Disable writes with `ROCKY_MCP_WRITE=off` or `<ROCKY_HOME>/mcp-write-off`.

The prior-attempts note's problem grouping no longer recomputes a command hash for every remembered failure: current-format failure records with a stored signature are classified from that signature; shell-hook records are classified as command failures directly; older records, or records without a signature array, still recompute the command hash. Measured on a 9,998-record real memory, single-fingerprint grouping dropped from 170–190 ms to about 14 ms and building the note dropped to about 12–19 ms; memory load is unchanged.

A failure with no error-signal lines whose command carries a secret or exceeds 1,200 bytes now matches its earlier occurrence in `rocky run`, `rocky watch`, and the shell hook. Those lookups now use the same bounded, redacted command form written to memory instead of the raw command.

When a command fails with an error recorded before in the same directory within the last 30 days (with at least one prior non-passing attempt), Rocky now builds a one-line ASCII prior-attempts note (capped at `600` bytes including `rocky: `, summarizing up to the five newest attempts plus observed edited file paths from local desk change cards, never stated testimony or raw error text, and ending with `Rocky records order, not cause. More: rocky attempts <fingerprint>`). The note is emitted across two lanes: on stderr or the hook TTY from `rocky run`, non-quiet `rocky watch`, and the shell hook's `_hookfail`, and as `hookSpecificOutput` (`hookEventName: "PostToolUseFailure"`, `additionalContext`, under `2 KiB`) from `rocky hook tool-result claude-code`. Delivery follows deterministic per-session arm assignment from the first bit of `sha256(session)` (`shown` vs `held`, with `unassigned` when no session is present under `CLAUDECODE=1` and `human` outside an agent shell; `held` keeps the existing `Same error as before ...` line in the command/shell lane and outputs `{}` in the tool-result lane), suppresses repeats to once per `(session, key)` in `~/.rocky/gate-state/<session>.attempts.json` or a 30-minute per-key cooldown in `~/.rocky/gate-state/no-session.cooldown.json` (capped at 500 newest keys, atomic writes), logs eligible moments and tool-result skips to the non-evidence derived file `~/.rocky/advisories.jsonl` (capped at `8 MiB`, storing `cwdHash` and a 16-hex `sha256` hash of the problem key in `key` rather than raw paths), stays strictly fail-open, and turns off completely when `ROCKY_ATTEMPT_ADVISORY=off`.

A new Claude Code tool-result hook lane (`rocky hook tool-result claude-code`) records failed, unwrapped `Bash` and `PowerShell` tool calls as `origin: "agent"` `failure` records in `memory.jsonl` and links `fix` and `association` records on a later pass when `~/.rocky/pending` exists. The hook reads stdin JSON up to a `1 MiB` cap (dropping over-cap input or stream read errors), waits at most `1 s` for the memory lock, writes no memory record on a busy lock or an unreadable recent window (appending a `kind: "skip"` row to `advisories.jsonl` on `PostToolUseFailure` unless `ROCKY_ATTEMPT_ADVISORY=off`), prints `{}` on stdout except for an eligible delivered prior-attempts `PostToolUseFailure` context response, and exits `0` on valid invocations. Commands wrapped in `rocky run` or `rocky watch`, undecidable command forms, interrupts, background calls, missing or zero `Exit code <N>` headers, and failures already recorded by the shell hook (`origin: "hook"`) for the same reliable command identity and directory within `5 s` are skipped without writing a memory record (recording a `kind: "skip"` row in `advisories.jsonl` on `PostToolUseFailure` unless `ROCKY_ATTEMPT_ADVISORY=off`). From the tool `error` text (combined stdout and stderr), stored failures keep only the bounded, redacted excerpt, normalized signature, and fingerprint (the same as `rocky run`), stamped with `agent: { vendor: "claude-code", session, agentId?, toolUseId? }`. `rocky setup --agent-hooks` and `rocky setup --auto` now write two additional Claude Code hook groups for this lane—`PostToolUseFailure` (matcher `Bash|PowerShell`, sync, `timeout: 5`) and a second `PostToolUse` group (matcher `Bash|PowerShell`, `async: true`)—and desk hook retirement keeps both groups alongside `SessionStart` and any `PreToolUse` gate. An existing Rocky install missing the tool-result hook groups inspects as `stale` in `rocky setup --auto` and `absent` in `rocky setup --status` until setup is rerun.

`rocky run` now stamps its `failure`, `fix`, and `association` records with `agent: { vendor: "claude-code", session }` when `ROCKY_AGENT_SESSION` holds a valid session id (`^[A-Za-z0-9][A-Za-z0-9_-]{0,127}$`), and omits `agent` silently when unset or invalid (`rocky watch` and the shell hook stay unstamped). Rocky links a failure to a later pass only when both come from the same agent session, or when either one has no session stamp; Rocky records order, not cause. When both records are stamped and `session` differs (or both carry `agentId` and `agentId` differs), new `fix` and `association` records are filtered out at write time and the memory loader applies the rule to confirmed links from `fix` records, while unstamped records keep linking as before. A new Claude Code `SessionStart` hook endpoint (`rocky hook session-start claude-code`) reads stdin JSON (up to `1 MiB`), attempts to append `export ROCKY_AGENT_SESSION='<id>'\n` to `$CLAUDE_ENV_FILE` (prepending `\n` when the existing file is non-empty without a trailing LF, and skipping invalid ids, relative or control-bearing paths, non-regular targets, and missing parent directories), and stays fail-open (`{}` on stdout, exit `0`). `rocky setup --agent-hooks` writes five Claude Code events (`SessionStart`, `UserPromptSubmit`, `PostToolUse`, `PostToolUseFailure`, and `Stop`, plus the optional `PreToolUse` hook). Without a usable desk hook, `rocky setup --auto` writes those same five events and refreshes any existing Rocky `PreToolUse` gate; with a usable desk hook, it writes or keeps the Rocky `SessionStart` and tool-result entries (and any existing `PreToolUse` gate) while dropping the three `agent-event` entries. An existing Rocky install missing `SessionStart` inspects as `stale` in automatic setup (which reports `written` on update) and `absent` in `rocky setup --status` (or `retired` when desk hooks meet the retirement check). `rocky hook listen-event` now drops over-cap stdin (more than 64 KiB) with empty stdout and exit `0` instead of handing the first 64 KiB to the handler.

`rocky attempts` and MCP `attempt_history` now join failures against local desk change cards (whose `FlowStep` records gain five additive fields—`start_ms`, `end_ms`, `cwd`, `tool_use_id`, and `desc`—while older cards stay valid) to surface card-observed repo-relative edits (`edited …`, `changes.state: "observed"`) and lane-scoped stated testimony (`bash-description` and `card-quote`, with `rationale` still taking precedence). `rocky attempts --card <card_id> --json [--limit 1..50]` filters attempts joined to one change card across all ages. When `$ROCKY_HOME/desk/tool-text-off` exists, both surfaces strip `bash-description` and `card-quote` at read time while keeping observed file paths and `rationale` testimony. Under sanitized MCP exposure, `attempt_history` now keeps observed files only when repo-relative without `..` segments or absolute prefixes, and canonicalizes testimony files relative to each failure's Git repository root (falling back to the failure's `cwd` outside a repo), dropping escaping paths into `more` without basenames; `recall`'s `attemptsSummary` stays unchanged.

`rocky mcp` adds a fourteenth read-only tool, `attempt_history` (appended after `session_timeline`; catalog version stays `1`). Given either a 16-hex `fingerprint` or a `query` (with optional `limit` 1..10, `attempts` 1..20, and `cwd` under raw exposure only), it returns each matching recurring error's chronological attempts—command, later outcome, observed or testified file changes, and stated notes—with an explicit notice stating order only, never a cause or verdict, and memory coverage metadata. Sanitized exposure spans all directories, omits `cwd`, keeps change paths relative to each failure's Git repository root (falling back to the failure's directory outside a repo; paths outside the root are counted in `more`), and drops the oldest attempt across entries first (then trailing entries) to stay under the response cap. On durable memory, `recall` hits for an error with two or more recorded attempts now also include an optional `attemptsSummary` (`attempts`, `passed`, `sameFailure`, `differentFailure`, `possiblePass`, `latestOutcome`), while single-attempt hits and non-durable hosts are unchanged. Hosts that pin the tool list must refresh it.

A few unusable lines in `memory.jsonl` (at most one per 1,000 lines read, at least one) no longer stop Rocky from answering or linking fixes, in either tail or full reads; they are still disclosed everywhere coverage is printed (including `stats`, `attempts`, `run`, `watch`, the shell hook, and GUI chat), `rocky run` and `rocky watch` qualify their failure wording to the records read whenever lines were skipped (without tail-positional phrasing on full reads), and a `read-race`, unexplained incomplete coverage, or more unusable lines than that allowance still holds GUI chat answers, blocks prior-fix claims, and pauses fix linking. GUI chat now also holds a full read whose skipped lines exceed the allowance (it used to answer with the disclosure). All three failure writers also refuse a non-integer exit code, and the shell hook handler drops calls with a non-integer exit code or a non-absolute directory (PowerShell `FileSystem::` UNC and drive locations are accepted): only the non-integer exit-code records were unreadable and paused fix linking, while records with `cwd: "="` parsed but were junk.

`rocky attempts [<fingerprint|query>] [--all-dirs] [--limit 1..50] [--json]` lists every recorded attempt at a recurring error in chronological order, showing each run's command, later outcome, and stated file changes when recorded (`said: edited …` or `changes unknown`). The memory reader now also accepts `origin: "agent"` and session `agent` stamps (written by `rocky hook tool-result claude-code` and `rocky run`), plus rationale `source: "mcp"` (and any lowercase-hyphen source) and `expectedCommand` with no writer yet.

Above the record or 32 MiB byte cap, Rocky now reads the newest records from the tail of `memory.jsonl` instead of stopping at the first records (blank lines take no tail slot, appends keep the JSONL line boundary on files without a trailing newline, and tail snapshots never write `memory.idx.jsonl` or the in-memory cache). `rocky run`, `rocky watch`, the shell hook, and GUI `/api/chat` answer from a readable tail window (tolerating a few skipped lines up to the allowance, with GUI chat keeping its coverage disclosure and still holding above the allowance or on a `read-race`), scoping `run` and `watch` failure lines to the records read (using singular `record` when 1 record is read). `rocky stats` adds `fix links: last written <YYYY-MM-DD HH:MM>` (or `fix links: none in the records read`), prints `memory: reading the newest N records (from <YYYY-MM-DD>)` (singular `the newest record` for 1) in tail mode, and reports `The records read span N days.` (singular `1 day`) in tail mode while keeping `Memory is N days old.` in full mode. Fix linking and `~/.rocky/pending` cleanup resume when a readable tail window (within the skipped-line allowance) has `oldestTs` (the minimum failure, fix, or association timestamp in the window) older than 8 hours and 10 minutes (a stray old timestamp can make a short window pass, risking a missed link but never a wrong one; a backwards clock pauses linking), and otherwise pause (including above the skipped-line allowance); when the deciding snapshot is a tail window and `~/.rocky/pending` existed at decision time, a successful `rocky run` or non-quiet `rocky watch` prints `fix linking paused: the newest N records do not reach back 8 hours and 10 minutes.` (singular `the newest record does` for 1) or `fix linking paused: memory coverage is incomplete.`, while sub-cap runs, runs with nothing pending, and the shell hook stay silent. `rocky export` still refuses past either cap, and MCP `memoryCoverage` adds optional `window` (`"tail"`), `startOffset`, and `oldestTs` fields (requiring `reason` of `"record-cap"` or `"file-size-cap"` and `truncated: 1` when `window` is `"tail"`).

When **Remove downloaded files** fails partway, desk Settings now shows which language pairs are still on disk instead of the state from before the attempt. A translation the daemon could not write to its cache is noted in the daemon log, and a download request that changes nothing no longer sends desks a second copy of the translation status.

Desk Settings adds a **Translate agent words to the display language** switch that asks an inline consent question before downloading about 20 MB of local translation files from `registry.npmjs.org` and `storage.googleapis.com` whenever a download is needed (consent is never stored), and runs translation locally with no text leaving the machine. Settings shows a status line (`Off`, `Needs download (≈20 MB)`, `Downloading…`, `Downloading… N%`, `Ready`, or `Failed: download|checksum|write|engine`) alongside **Remove downloaded files**, which deletes the downloaded engine, models, and `ROCKY_HOME/translate` cache and turns the switch off. Change card detail translates "Agent said" quotes into the display language, showing `Translating…` until ready and then the translation with `translated from <language>` and a **Show original** / **Show translation** toggle. Done-list tooltips read only already-cached translations so hovering never starts a translation. Quote translation messages and fields bump the desk pipe protocol to 5 (older desks see a version mismatch, so the desk and daemon must be updated together).

Quote translation sends paths and commands to the engine as word-like tokens (`V1`, `V2`, …) instead of empty tags, which the engine dropped before translating. That left sentences such as `Di <path>:` broken, so output repeated words (`In In <path>:`) and capitalized the word after a path. A line whose tokens do not come back intact is translated once more with the old tags. Translations cached before this change stay until **Remove downloaded files** clears the cache.

On Windows, a maximized desk window shows the switches and the language choice in Settings again. Rows were laid out at the full window width while their card stayed at the 880 px column, so the card clipped everything on the right.

A failed translation download or removal in desk Settings now says what went wrong in a sentence (translation is off, the rocky CLI could not start, the files could not be deleted) instead of showing the daemon's code word, and a failure with no reason reads `Request failed.` instead of ending in a colon.

Memory search checks cited code when it reads a reason. It follows a cited file that moved or a symbol that was renamed in place (when the quote includes its declaration), hides a reason whose cited code is gone, and marks one whose condition changed. A reason is still shown, marked as moved, when an identical copy of its code exists in another file, and marked as uncertain when the repository is too large to search completely. A newer agent proposal takes the place of the agent proposal it names, but never of a reason a person wrote or accepted. A search for a symbol can also find reasons on code up to four imports or calls away in TypeScript, JavaScript, Rust, and Python.

`propose_rule` accepts one to three rules in one call.

`propose_rule` checks each rule of a batch on its own, so one refused rule no longer blocks the others. A claim with an exclusive word such as `only` or `never` and no quote from a test file is now recorded with a warning instead of refused. `rocky why --propose` and `rocky why --proposals` show that warning too. A reason whose quoted test is still intact no longer carries it.

`search_knowledge` with an empty query and no other argument returns the repository overview, and `fetch_record` can read every recorded reason listed there.

On Windows, the desk's Done list shows a project's change cards again. It had compared the card's stored path (lowercase) with git's spelling of the project path, so no card matched.

In the desk's change card detail, diff lines show their code again instead of "…", and the agent's words under "Agent said" read as plain text: no markdown bold, backticks, headings, list markers, code fences, or link syntax. Paths, slashes, and an `*` used as an operator stay as written.

`rocky why <file>`, MCP `why_file`, and the repository overview (`search_knowledge` with an empty query) no longer show an agent's proposal next to the newer one that replaces it. The replacement also shows for files that only the old proposal named. The old one comes back if its replacement is retired or goes stale, and `rocky why --all` still lists it, marked as superseded. It also stays where a replacement you promoted has no matching rule in `.rocky/invariants.md`. A reason a person wrote or accepted is never hidden this way.

The repository overview now includes reasons a person recorded with `rocky why --add` without naming a file. Before, it left them out. They come first, up to eight of the ten places, and reasons that name a file fill the rest. If some do not fit, `ownerRulesHidden` says how many, for example `+5 aturan owner tersembunyi`.

`rocky why <file>` no longer says that no record names a file when change cards for it are listed below.

When desk hooks are installed in the same Claude Code settings file, `rocky setup --desk-hooks` and automatic setup remove rocky's `hook agent-event claude-code` entries, because the desk hook already hears Claude Code. Removing desk hooks does not put them back; run `rocky setup --agent-hooks` for that. `rocky setup --status` reports them as retired.

The PreToolUse hook (`rocky hook gate-event`) no longer blocks edits or asks an agent to record a reason first. Prompt-clarity and failure-cycle notes now reach the agent as `additionalContext`. `ROCKY_GATE_MODE`, `ROCKY_RATIONALE_GATE`, and `ROCKY_GATE_OVERRIDE` are gone. `rocky hook agent-event generic --rationale` and `rocky why --add` still record a stated reason.

`rocky why`, `rocky teach` (and MCP `teach_lookup`), and MCP `why_file` now surface a change card's `sequence` (stating command and edit order, not cause) when present.

`rocky teach` and MCP `teach_lookup` answer from change cards (matched by function name, line, or whole file) when no explain record matches.

Failed commands on change cards now show their exit code and one redacted error line, and PowerShell commands appear in the card sequence.

Desk: the Agents tab is now a project sidebar with two views of agent steps (Timeline by time, Turn steps by order), a step detail panel, and harness icons. The daemon now reports each agent's harness.

Desk Settings are grouped into General, What Rocky records, Notifications, Agent tools, Repos, and Remove. Each setting has a switch and a one-line note on what it does. Agent tools and repos show a colored status chip and their config path or folder with the home folder written as `~`. Repos show only the actions that apply, so an allowed repo offers **Stop recording** and **Delete history**. Remove Rocky sits in its own red card. The shell row now uses the shell hook switch; before, it showed a harness switch the setup engine does not accept for the shell. Paths in the setup notes banner also start with `~`.

The desktop app adds change cards: the "Done" list shows live-updating change cards with file or repo search, a detail view with each edit's code snippet, logic labels, the agent's own words, and a step timeline, a paged full diff, subtle entrance, slide, and pulse motion, and a **Change cards** switch in Settings.

On Windows the desktop app draws its own title bar: the mark, **Agents**, **Flow**, and **Settings** tabs, and minimize, maximize, and close buttons. Snap layouts still show on maximize, and close still hides the window to the tray. A change card opens as a modal over the page you were on; Escape, a click on the dimmed backdrop, or **Close** returns you there, and from a diff Escape steps back to its card. The **Flow** tab draws which files each agent read and changed across the loaded change cards: one strand per turn, subagents branching from their main agent, and agents working right now in blue. Hovering a file or an agent brings its strands forward; clicking opens its latest card. Change cards record the files the agent read with the Read tool (`reads`, at most 40 per card; cards written before this have none). The "Done" list is now one list instead of a stack of cards: each turn is a row with its time, what you asked, its meta line, and one chip per changed file (`cards.rs ×3` when a file was edited three times, at most four chips then "+N more files"; two files with the same name keep their parent folder). A plain chip that every edit of a card shares, such as "outside repo", shows once in the meta line. The Agents tab keeps a project sidebar beside a column up to 1200 px wide, other pages stay in a centered column at most 880 px wide, and the Agents tab section title reads "Done". Secondary text is darker and meets WCAG AA contrast on both the page and card backgrounds. Tab and Shift+Tab move focus through the tabs, the "Done" rows, the modal's **Close**, and the Flow rows, and Enter activates the focused one.

On `UserPromptSubmit`, the desk hook records the prompt you submit to Claude Code (cut to 16 KiB, redacted before control characters other than newline and tab map to spaces, then cut to at most 1,000 characters) for change cards. The background process removes it from the event before writing `desk/history/`. While `<ROCKY_HOME>/desk/cards-off` exists and while **Change cards** is switched off, the hook records no new prompt, the daemon clears held live prompts and drops incoming prompts, and no new cards are built: while switched off, no prompt is kept or shown. Purging a repo's capture (`rocky setup --repo <path> --purge-capture` or Settings) also deletes that repo's change cards, and removes that repo's blocks from the change cards in every other card log, keeping unparsable lines unchanged. Cards under a nested repo or linked worktree inside the purged folder are kept, and other logs are scrubbed only for a path Rocky knew as a repo that is not a filesystem root or a folder holding your home folder; otherwise they are left alone and the CLI says so. The CLI tells you when a log could not be changed, or holds an unreadable line that may name the repo, so you can run the purge again.

The daemon builds change cards after each agent turn and serves them—along with live card pushes, card details, and paged block diffs—over desk protocol 4 (older desks see a version mismatch); the cards cursor is an opaque string. Protocol 4 also adds optional live `AgentStatus.prompt` (never written to `desk/history/`, though its source text passes through the spool file and may be stored in a change card while change cards are on), `TimelineEntry.dur_ms` (populated when a tool outcome arrives), and `AgentStatus.harness` (the harness an agent runs in). Remove Rocky (and `rocky setup --auto remove --json`) also deletes change cards and spool files (`<ROCKY_HOME>/desk/cards/`, top-level `*.json` in `<ROCKY_HOME>/desk/spool/`, and `<ROCKY_HOME>/desk/spool/bad/`).

`rocky why <file>` now appends an "Agent changes to `<file>` (newest first)" section reading up to the 5 newest local change cards for that file (derived prompt title, matching symbols, logic labels, quoted agent words recorded as unverified, and Bash attribution, without source code). MCP `why_file` also returns bounded, code-free `cards[]` and `cardsCoverage` alongside `items` and `rationales`.

Change cards now shorten paths outside the repo to `~/` against your OS user home. Before, the daemon measured `~/` against the Rocky home, so an edit to a file under the Rocky home was stored under a `~/` path that named a different file. Cards written before this keep their old paths. When the daemon cannot find your home folder, such paths stay absolute.

With `CLAUDE_CONFIG_DIR` set, the desktop app's setup also keeps Rocky's hooks in `~/.claude/settings.json` when that folder holds Claude Code config. Some terminal hosts copy that file over the profile on every new terminal, so hooks written only to the profile were gone before the session read them.

- Automatic setup reads MCP JSON configs that contain `//` or `/* */` comments. After Rocky writes such a file, it is plain JSON and the comments are gone.
- A detected harness whose config folder does not exist yet gets no setup row and no refusal until the folder appears.
- Capture names a consented folder whose `.git` is empty as not a Git repository, instead of reporting a Git failure.

The desktop app asks once for setup consent, and its Settings switch harnesses and the shell hook, reinstall, manage repo capture, and remove Rocky.

`rocky setup --auto` adds `shell on|off` and `repo list`.

Removal keeps the recovery copy beside a refused path and finishes a pending transaction first.

While the desktop app's background process runs, it captures Listening history for consented repos, so `rocky dash` no longer has to stay open. `rocky dash` skips a repo the background process is capturing.

A linked worktree of a consented repo is captured once a session starts in it.

Windows x64 and Linux x64 installs now carry the desktop app through an optional platform package. Bare `rocky` copies it into `ROCKY_HOME/bin` and opens it, and falls back to the browser view when it cannot.

The experimental desk daemon keeps 24 hours of desk history in `desk/history/` and restores agents and timelines from it after a restart. It places subagents under their main agent and shows the task description supplied when they start. Desk settings live in `desk/settings.json`.

Breaking: the desk and daemon pipe protocol was bumped to version 3 (now version 4 above). A desk and a daemon from different versions refuse each other.

Hidden `rocky setup --desk-hooks <path>` / `--uninstall-desk-hooks` for the experimental desk.

The experimental desk hook records the Bash command and tool description as redacted text of at most 200 characters, unless `desk/tool-text-off` exists in the Rocky home.

`rocky setup` writes Claude Code agent and desk hooks to `$CLAUDE_CONFIG_DIR/settings.json` when that variable is set, prints the settings path it used, and refuses an empty or non-canonical value. Hooks installed earlier into `~/.claude/settings.json` while `CLAUDE_CONFIG_DIR` was set stay there, because status and uninstall now look at `$CLAUDE_CONFIG_DIR/settings.json`. To remove them, unset `CLAUDE_CONFIG_DIR` and run `rocky setup --uninstall-agent-hooks` or `rocky setup --uninstall-desk-hooks`.

`rocky setup --agent-hooks` and `--desk-hooks` print a note when `--yes` is given: hook installs still ask in a terminal, and a run without one installs nothing.

Hook setup no longer reports a retained previous config when the retained copy matches the file it replaced. The copy is still kept for recovery.

Remembered commands and rationale excerpts are now redacted before control characters are flattened. Before, a token right after a terminal escape sequence (for example `ESC[31m` followed by a GitHub token) went unrecognized and was stored in full. Records written before this fix are not rewritten.

The experimental desk shows subagents under their main agent and opens a timeline for each agent. A settings view switches the subagent tree, desk history, tool text, notifications, and language, and a normal start asks once whether the desk should start at sign-in. The desk sends notifications for needs-you, failed, and done turns, and a click opens the window. It can start at sign-in in the tray, brings the running window forward on a second launch, speaks English and Indonesian, and carries its own icon on the exe, window, taskbar, and toast. A daemon that stops answering no longer holds the desk for about 50 seconds; the connect attempt is now bounded at about 5 seconds.

The experimental desk and its daemon run on Linux: a per-user Unix socket with lock files beside it, autostart at login through an XDG autostart file, and desktop notifications on the session bus. CI builds and tests the Rust workspace on Linux. The desk's Settings view has a Quit row, so the desk can be closed on a desktop that shows no tray icon.

- The desktop app runs `rocky setup --auto <action> --json` without prompts. With recorded consent, setup can create Copilot's `hooks/` directory or Antigravity's `~/.gemini/config/`. Installing a managed plugin or extension can create missing profile directories, including Pi's full `~/.pi/agent/extensions/` tree. The `remove` action cleans up Rocky-owned entries.
- Claude Code MCP registration under `CLAUDE_CONFIG_DIR` now writes `.claude.json`, the file Claude Code reads there.
- An empty `ROCKY_HOME` is treated as unset.
- Repo capture consent can record a decline, and a Git worktree follows its main repository's decision.
- A version tag runs the release workflow in CI, and npm trusts the workflow's OIDC identity instead of a stored token.
- On Windows, the git and setup helper commands Rocky starts no longer open a console window.
- The desktop app's background process now restores Rocky's hook and MCP entries when another program removes them, backs off when a file keeps losing them, and shows every failure in the health strip.
- While consent is approved, `rocky hook uninstall` also turns the shell hook off in the desktop app, so the background process leaves it removed. `rocky setup --remove`, `--uninstall-agent-hooks` and `--uninstall-desk-hooks` refuse while consent is approved; use the harness switch in Settings, Remove Rocky, or `rocky setup --auto remove --json` (which records `removed` consent) instead.
- The shell hooks report config directory variables once per shell, so entries also reach profiles that use `CLAUDE_CONFIG_DIR` and similar variables. Shell hook protocol is now 0.6.0: run `rocky hook install` once so installed hook files pick up the change; `rocky hook status` names the mismatch until then.
- Breaking: the desk groups a session under the repo where it started, and its header branch is also the one it started on; a later prompt in another directory no longer moves it.

## 2.0.0 — 6 November 2026

Major release: Rocky retires its mascot persona. CLI, hook, GUI, and MCP output is plain, neutral English, following [docs/output-principles.md](docs/output-principles.md). Evidence rules, hedges, coverage disclosures, `--quiet`, exit codes, and JSON shapes are unchanged.

Output that changes shape (scripts that parse the old lines will break):

- **One `rocky:` prefix.** Every Rocky-owned stderr line, prompt, and hook speech line starts with `rocky:` instead of `[Rocky]`. Indented block lines lose the `♫` marker.
- **`rocky --help` and `rocky stats` print no art on stdout.** Help output starts with its first text line.
- **Prompts end with a question mark and show their choices.** The Bash guard asks `rocky: Run it anyway? [y/N]` (was `you sure, question (y/n)`; still only `y` runs the command), setup asks `rocky: Configure MCP hosts now? [y/N]`, the registry consent ends `Allow registry lookup? [y/N]`, and the `check` and `quiz` answer prompt is `rocky: Your answer:`.
- **Failure and fix lines are plain sentences.** For example `New error recorded (exit code 1).`, `Same error as before, first recorded 3 days ago.`, `No fix recorded yet.`, `Command passes now; linked to the earlier failure. The change itself was not recorded.`, and `Last time, the same command passed again afterward. The change itself was not recorded.` The hook uses the same wording as `run` for a possible fix.
- **Coverage lines keep their `memory coverage incomplete:` prefix**; the rest now reads like `Only the first 40 records were read; later lines were not read.` or `1 line could not be used.`
- **Agent gate deny reasons are reworded.** The `rocky hook agent-event ...` command in each reason is byte-identical and now comes last, after `Run:`.
- **Teach card headers** (CLI and GUI `/api/teach`) read `Witnessed: an agent stated why, and rocky recorded it.` and `Assembled from evidence, not witnessed.`
- **Usage errors** read `Unknown command "x". Run rocky --help to list commands.` and `Unexpected argument: junk. Run rocky --help for the command list.`
- **Queued dictionary labels, ambiguity questions, guard rule messages, GUI copy, model prompts, and MCP tool descriptions** are reworded. A pristine `~/.rocky/guard.rules` is rewritten on the next `rocky hook install`; an edited one is kept.
- **Hook protocol 0.5.0.** Run `rocky hook install` once so installed hook files print the new lines; `rocky hook status` names the mismatch until then.

Removed:

- **`rocky setup --voice-skill`** and the bundled voice skill. The flag now exits 2 as an unknown option. `rocky setup --check` and `rocky setup --status` report a voice skill left by an older install, and `rocky setup --remove` moves a managed copy into that host's `.rocky/backups/voice-skills/` folder after the usual consent. A copy that was edited or carries no ownership marker is reported and left in place.
- **The ASCII and pixel-art mascot** in the help, `stats`, and the GUI. `docs/character.md` is replaced by `docs/output-principles.md`.

## 1.1.0 — 5 November 2026

Minor release about honest output: Rocky says what he heard and what he did not, keeps secrets out of what he stores, and no longer goes silent or crashes where he used to.

Output that changes shape (check scripts that parse it):

- **Default output drops record ids and internal labels.** `what`, `how`, `why`, and `quiz` no longer print `id=`, `ts=`, `source=`, `agent=`, `coverage=`, or `confidence=`; they say who reported a change and whether its file list is complete. `stats` drops internal record names and reader counters. Set `ROCKY_VERBOSE=1` to bring the ids and counters back.
- **`rocky --help` is a short grouped view that fits one screen.** The full reference moves behind `rocky --help --all`. Bare `rocky` and `rocky --port=N` in a pipe print that short view and exit 0 instead of reporting an unknown command.
- **GUI chat answers keep their trace apart.** `/api/chat` answer text reads `best match: <label> (<kind>). remembered, not proven.`; the record id, decision, detail, coverage, and renderer lines move to a separate `trace` field, and `coverage.reason` is words, not a code.
- **MCP `why_file` adds a `rationales` array.** The change is additive; existing fields keep their shape.

Security:

- **`rocky check` scans for secrets when the last diff section has no hunk.** A binary file, a pure rename, or a mode-only change as the last section made the parse incomplete and skipped the whole secret scan, while pre-push stayed fail-open at exit 0.
- **Secrets stay out of stored records.** Fix and association records store the same bounded, redacted command the failure record stores, `rocky check`'s comprehension note redacts the risky line and the typed answer, and remembered excerpts are redacted.

Fixes:

- **`rocky check` always states its result.** A clean run prints one line naming its scope (`checked net change: N new text lines, M files. no secret hit.`). A risky line with no terminal to answer on says the question was skipped, and Windows no longer prints a question it cannot read an answer for.
- **Manual `rocky check` covers the commits no remote has.** Without an upstream it no longer scans the whole history; with a diverged upstream it diffs from the merge base, so the upstream's own commits are not read as new lines.
- **Fixes link across Windows spellings of one directory.** A Git Bash hook failure in `C:/Users/x/p` followed by a `rocky run` success in `C:\Users\x\p` now links, and drive-letter case or a trailing separator no longer breaks the link. Other platforms still compare exactly, and `confirmed` still needs the same command identity, the same directory, and the 8-hour window.
- **Remembered excerpts keep the decisive error line.** The excerpt holds the first error-looking line plus the last three lines, so `npm error Missing script: "build"` or a `SyntaxError` line comes back in recall instead of npm's log pointer.
- **The GUI stays up when no browser opener exists.** A missing `xdg-open` or `open` killed the foreground GUI right after it printed its URL; Rocky now says to open the link by hand. `--no-open` works without a terminal.
- **File-scoped reasons close the loop.** `rocky why --add "<text>" --files a.ts,b.ts` stores a reason for those files instead of swallowing the names into the text, and `rocky why <file>` and MCP `why_file` speak the reasons recorded for that file. A reader that stopped at its record bound says so instead of claiming no record names the file.
- **Partial memory reads are named in plain words.** When memory cannot be read whole, Rocky says how many lines he cannot use and, at the record cap, `first N records heard, later lines not heard.` `teach` and `sessions` now say it too. The rationale gate allows instead of denying when its evidence read stopped at a cap, since evidence past the cap can never satisfy it.
- **Link lines say what Rocky heard.** A success after a failure prints `command works now. same command fail before. I link them. I not hear what change. good good good.`, the hook line names the command, and a gap under a minute reads `under 1 minute`.
- **`rocky teach --ladder` stays in English** when no git history covers the selected lines, and the GUI Teach language defaults to English.
- **cmd.exe is named when it rejects a command.** On Windows, `rocky run` and `rocky watch` add `cmd.exe parsed this command. bash or powershell words not heard there.` when cmd.exe's English rejection text appears. Other locales stay silent rather than guess.
- **`rocky hook install` tells the truth about PowerShell.** When the execution policy is Restricted or AllSigned, install and status say PowerShell blocks scripts and print the `Set-ExecutionPolicy -Scope CurrentUser RemoteSigned` fix instead of claiming working ears; the profile is still written and the exit code stays 0. Windows prints a line before the slow host probe, a newly created `~/.bashrc` says only Git Bash hears it, and a refused profile outside home names `ROCKY_HOOK_ALLOW_PROFILE_OUTSIDE_HOME=1`.
- **The repl reports a usage error the way the CLI does** instead of `command stumbled`.

Performance:

- **Commands load on demand.** `rocky --version`, each shell-hook spawn, and each agent-hook call no longer evaluate 147 modules before reading their arguments; the startup import closure is 8 files.

Docs:

- README and `docs/reference.md` name every outbound call, including the models.dev catalogue fetch and the opt-in Jev ranking call, and document `ROCKY_VERBOSE`.

## 1.0.1 — 7 October 2026

Patch release: the harness picker 1.0.0 described is now reachable, and the Bash hook smoke test no longer reports false failures under a privileged user.

- **Bare `rocky setup --harness` opens the harness picker 1.0.0 described.** The value-less flag stopped with a usage error, and the picker that shipped beside it was never called from setup, so no interactive run could reach it. An interactive terminal now gets a checkbox list of the five hosts with MCP adapters (Claude Code, Codex CLI, OpenCode, Gemini CLI, Copilot CLI): Up/Down move, Space toggles, Enter accepts, and the menu redraws in place instead of stacking a copy per keypress. Picks feed the existing `--harness <id>` MCP path, and every ticked host reports its own result line. A non-interactive run still stops with exit code 2 and the example command; cancelling, or accepting an empty list, changes nothing and exits 1. The picker cannot be combined with explicit harness ids or with another setup action, the per-host MCP/Listening phase is gone because setup has no Listening step per harness yet, and `rocky --help` documents the flag.
- **The privileged-user smoke skip now happens before the hook consumes the queue.** The Bash hook smoke test made its labels queue unreadable and only probed readability after the hook had run, so a root account with `CAP_DAC_OVERRIDE` read the queue, the probe then saw a missing path, and three assertions that no privileged run can pass were reported as failures. The probe moves ahead of the hook: a privileged run skips those three checks by name, while an unprivileged run still executes all three.
- The README release link now points at the current release instead of a stale `v0.8.0` label, and `docs/reference.md` names the current package version.

## 1.0.0 — 1 October 2026

The first major release. Rocky now listens across consented repositories, sets up harnesses by explicit target, serves thirteen read-only MCP tools, and turns the GUI Main tab into a chat surface.

Breaking changes:

- **`rocky setup` needs explicit harness targets.** Non-interactive `rocky setup` without `--harness <id>` now stops with exit code 2 and no longer configures every detected host. Interactive runs open a harness picker with a numbered fallback. Use `rocky setup --harness codex --yes` for MCP only, or add `--listening` to enable Listening. `--agent-hooks`, `--uninstall-agent-hooks`, and `--voice-skill` keep their old paths.
- **MCP serves thirteen tools instead of eight.** The eight existing tools keep their names and shapes. Five new metadata-only Listening tools follow them: `activity_recent`, `activity_for_file`, `bundles_list`, `bundle_get`, and `session_timeline`. Hosts that pin the tool list must refresh it.

New:

- **Listening v1.** Rocky can record file activity in repositories you consent to (`rocky setup --repo <path> --allow-capture`, `--revoke-capture`, `--check-capture`). It reads only files that `git ls-files` lists and that Git does not ignore. A root that Git cannot read is refused. Events go to a local event log, a GUI-owned collector reconciles them under a lease, and `rocky hook listen-event <harnessId>` accepts native harness events (stdin JSON only, fail-open, empty stdout). The GUI gains a Listening tab with a repo dropdown and one-click Listen.
- **Listening has a stated disk budget and a delete path.** Each consented repository holds at most 160 MiB under `~/.rocky/listening/`: 32 MiB of events and 128 MiB of snapshots, with the oldest dropped first and a gap marker left in the event log. Consent, in the CLI and in the GUI, states this budget before you agree. `--check-capture` shows the disk held against the budget. The new `--purge-capture` revokes consent and deletes that repository's history (asks first, no undo). `--revoke-capture` still keeps history and now names the purge command. The GUI Listening tab shows the same disk figure and has a **Delete history** button that needs a second click within five seconds. `--repo` accepts a path relative to the current folder, and revoke and purge work for a consented folder that has moved, vanished, or lost its `.git`.
- **Listening consent works on Windows short paths.** A repo reached through an 8.3 short name (such as `C:\Users\RUNNER~1\…`) was refused as not a Git root, because Rocky compared the short spelling with the long one Git reports. Both sides now resolve to the long name before comparing. Files over 1 MiB keep no snapshot, and one pass walks at most 10,000 paths; these are safety bounds, not budget.
- **Harness registry and MCP adapters.** A closed registry names 11 harnesses. MCP adapters with detect, merge, and verify steps ship for Claude Code, Codex CLI, OpenCode, Gemini CLI, and Copilot CLI (honors `COPILOT_HOME`). `rocky setup --check` probes all thirteen tools. `--raw-trace` is parsed but not yet wired: setup stops instead of granting it.
- **Main tab becomes a chat surface.** Chats get a sidebar with search, day groups, rename, and two-step delete (stored in browser storage, because `/api/chat` keeps no conversation). The composer gains an Auto / Memory / Code route picker, a Jev toggle, and a stop button. Answers show origin and Held badges, a decision drawer, and a sources drawer that summarizes whole memory records.
- **Dash rework.** History groups moments by witnessed change, with one diff per change, shared-commit and after badges, and stored snapshots. New panes show cross-file bundles, a references panel (LSP-shaped resolver), and a context badge with expand and shrink. The empty pane is a guide, and the why popover leads with how Rocky knows (Witnessed / Assembled / Nothing held).
- **Teach provenance.** Teach cards add three-tier git provenance (blame, show, log) with per-source evidence pointers and an exhaustion flag. Rationale and explain records can carry a bounded, redacted git anchor.
- **Advisory checks, never blocking.** `rocky check --prompt` scores prompt clarity locally. `rocky check --decompose` and `rocky brief --decompose` split a staged change into behavior, fields, and verification. `rocky stats --cycles` and a gate note report failure cycles (the memory circuit breaker ships as an advisory). `rocky brief` lists untried features. All of these exit 0 and use no model.
- **Gate hardening.** The rationale gate checks explain evidence with a file-path fallback, indexes its evidence, audits deny decisions, and offers a strict mode with a human override. Garbage rationale and explain text is rejected without being recorded.
- **Bash guard decisions are remembered.** Each guard decision (cancelled or proceeded) becomes a bounded `guard` record, and `rocky stats` counts guard stops by rule.
- **CS concept cards.** Four computer-science concepts join the lexicon, with a one-line terminal pointer, a GUI card, and coverage in `rocky digest`.
- **Retrieval.** `search_knowledge` indexes rationale and explain records, expands CamelCase and PascalCase tokens, and an advisory fingerprint sidecar plus a lazy memory index make a recall miss load memory once.
- New assets: a zero-dependency OpenCode plugin template and a `BASH_ENV` subshell hook that lets non-interactive Bash shells report failures to local memory. Nothing leaves the machine.

Also in this release:

- **Main and Listening stay responsive during snapshot collection.** Consent-gated reconciliation runs in a Node worker while the foreground loop renews leases and limits each repo to one pending scan. Closing the GUI waits for worker shutdown before releasing ownership. Historical bundles are computed only when requested, not at startup; stored memory, repository consent, and token/Host checks are unchanged.
- **MCP stats use the same bounded field allowlist on both read paths.** Durable snapshots now reuse the existing safe stats projection, so new CLI-only guard counters and per-rule metadata cannot incidentally widen the MCP response. Stored guard events and `rocky stats` counts are unchanged.
- **PowerShell speech regressions wait for actual publication and drain.** Both real-host fixtures wait for the first durable failure, the repeat message file, and the owning prompt's drain before exiting. Fixed settle echoes are gone; complete stderr capture waits for stream close, and production hook behavior is unchanged.
- **Memory-only Main chat searches whole records locally.** On complete bounded snapshots, it scans every record, keeps complete relevant matches, rejects weak overlaps, and holds instead of clipping when coverage is incomplete or full evidence exceeds the context bound. Memory-only questions never call BYOK or remote Jev; loopback Ollama remains local. Code-question BYOK behavior is unchanged.
- **Main chat answers code questions with quoted evidence.** With a BYOK model configured, a code question in the GUI Main segment scans the launch repository, ranks files against the memory prior, and answers from memory first with `path:line` excerpts shown below the memory cards. Retrieval is capped at three bounded rounds; after that Rocky answers with what he read and says what was not checked. Dash panes, the `rocky recall`/`teach`/`why` CLI, and the read-only MCP tools are unchanged.
- **The Main footer claim is now scoped.** Main states the bounded egress a code question uses: question, carved excerpts, and memory evidence, redacted and capped, to the model you configured. Dash keeps `Local Only | No Egress`. A memory-only question, and a code question with no configured model, reaches no external host.
- **Main chat now follows a familiar conversation flow.** The welcome occupies the empty state, active turns stay near the composer, input grows to multiple lines, Enter sends, and Shift+Enter adds a line. Loading feedback uses a restrained typing indicator and respects reduced motion. The inactive attachment control is removed; the composer keeps the model and Jev controls, and the duplicate header model chip hides on narrow screens.

## 0.8.0 — 27 August 2026

A major release introducing a local browser GUI to replace the terminal dashboard, teach mode with deterministic evidence ladders and witness record capture, and bounded secret scrubbing:

- **Local browser GUI replaces terminal dashboard.** `rocky` and `rocky dash` open a local web page on `127.0.0.1` in your default browser. Both commands share one loopback server with `Main` and `Dash` tabs. Default port is `7777` with automatic port fallback and `--no-open`/`--port` options. Security controls enforce random 128-bit launch tokens in `X-Rocky-Token` headers, `Host` header verification against DNS rebinding, and path confinement to the launch repository.
- **Visual teach cards and repository filtering.** Selecting code in the Dash pane displays a `Why, question` action to open an inline evidence popup. The Dash file tree groups files by repository root and supports search with exclusion patterns (`!pattern`). The comparison view supports side-by-side diffs, single-side swaps, and strict line or loose file matching.
- **Optional BYOK model provider (beta).** Settings configures an optional OpenAI-compatible or Anthropic endpoint, key, and model. Keys are stored in `~/.rocky/gui.json` with `0600` permissions. Model responses are marked `Model Guess (Beta)` in grey with prompt redaction and concurrency limits. Models.dev catalog integration caches validated options weekly.
- **Teach mode (`rocky teach`).** Inspects why specific code exists: `rocky teach <file>[:<line>] [--ladder] [--stdin] [--quiet]`. Authoring agents record rationale into append-only `explain` records (`--explain-code` and `--explain-business`). PostToolUse hooks spool written hunks, and notify hooks link them into memory.
- **Deterministic why-ladder on cache miss.** When no witness record exists, Rocky walks local evidence (AST constructs, enclosing functions, callee definitions, adjacent comments, test references, git log commit history, and PSR-4 PHP `use` statements) up to five hops without disk writes.
- **Eighth MCP tool (`teach_lookup`).** Bounded read-only sanitized MCP tool returning witness cards or assembled ladders.
- **Path hygiene.** The `--files` parser discards shell fragments, operators, and invalid paths before saving records.

## 0.7.6 — 22 August 2026

A minor release adding a full terminal dashboard surface and a retrieval bug fix:
- **`rocky dash` grows a real surface line.** Home, browse, and compare now share one renderer core built on a pure cell buffer (wide-glyph/emoji-aware, SGR run collapse), a single-axis flex solver, and a keymap registry with layer resolution. Bare `rocky` on an interactive terminal opens the home surface directly; dash, repl, and compare all route through it.
- **Compare surface**: mark-then-pick timeline with per-side diffs, a file index, and a git-diff correlation ladder that resolves the change nearest a chosen moment. `rocky dash` opens compare directly; the separate compare CLI alias is dropped.
- **Rendering honesty**: why-card reason text is redacted at the render boundary, golden frames cover every surface at three sizes, mouse wheel scrolling and ascii-mode border degradation are in, and `ROCKY_TUI_MOTION=off` freezes motion for accessibility and deterministic tests.
- **`recall` and the dashboard's list filter stop surfacing agent transcript envelopes as rationale.** A triple's intent text was sometimes a whole captured `<task-notification>` envelope rather than the user's stated reason; a document containing everything matched every query. Envelope text is now excluded from the retrieval token bag and the list label, read-side only — stored evidence and `memory.jsonl` are untouched.
- Public attribution notes (README, docs) no longer name the specific work Rocky's character is inspired by; the non-affiliation and originality framing stays, the title doesn't.

## 0.7.5 — 21 August 2026

A patch release from the first day of dashboard dogfood:
- **`rocky dash` now shows the reason text it was hiding.** Rows labeled bare `rationale`/`triple` and an empty Rationale tab were a display bug, not missing data: rationale records keep their text in `excerpt`, and triples nest `intent`/`rationale` as `{ text }` objects — field shapes the dashboard never read. Rows now label from the real text, and the Rationale tab renders the intent plus the stated why.
- **The rationale gate's own retry instruction now works.** Comply with `run: rocky hook agent-event claude-code --rationale ... --files ...` after a deny, and the gate recognizes that evidence: it reads memory for a fresh, file-linked rationale before denying a first-touched file, instead of relying purely on deny-once-then-fail-open. `--files` is now actually stored — it was parsed and silently dropped before.
- **Any harness can now grow a why-trail with Rocky, not just Claude Code.** `rocky check` speaks one non-blocking line before a push naming changed files with no fresh stated reason and the exact command to record one — universal because `git push` is universal, and silent in repos with no recent agent activity. A harness that can block its own tool calls may opt into the same deny-once gate Claude Code uses via `rocky hook gate-event generic`. Fixed alongside: the notify command could hang forever when stdin was an interactive terminal instead of a vendor payload pipe.

## 0.7.4 — 21 August 2026

A minor release adding an interactive terminal dashboard, phase 1:
- **`rocky dash`** browses memory (failures, fixes, triples, sessions, invariants) in a two-pane terminal UI: a records list and an inspector with Info, Rationale, Diff, and JSON tabs. Fuzzy search (`/`), a filter cycle (`f`), and a lazygit-style keymap (`j`/`k`, `Ctrl+d`/`Ctrl+u`, `[`/`]`, `?` for help) — read-only, zero runtime dependencies, and built on a pure render loop so every frame is unit-tested.
- **Bare `rocky` on an interactive terminal now opens the dashboard directly** — the same idiom as `claude`, `lazygit`, and `k9s`. Bare `rocky` in a script or CI pipe keeps printing today's usage text unchanged, and `rocky --help` is untouched.
- Non-TTY, Git Bash/MinTTY, and legacy consoles without VT processing all fall back to `rocky stats` with a plain explanation instead of painting garbage or hanging.

## 0.7.3 — 21 August 2026

A patch release closing a gap the 0.7.2 hook fix left open:
- **Hook speech never touches the console device directly anymore.** `speakTty` kept a fallback that wrote straight to `/dev/tty` (POSIX) or `\\.\CON` (Windows) whenever the speech-file environment variable was unset. On Windows that write lands on screen instead of throwing, so any process inheriting the console host — including a test run — could paint Rocky's hook output over whatever else owned the terminal. Both shipped hooks have set the speech-file variable since 0.7.2, so the fallback only ever served stray non-hook invocations; it is gone, and hook speech is silently discarded without a speech file instead.

## 0.7.2 — 20 August 2026

A patch release cleaning up the passive hook lane — the path that runs at every prompt, on every command, without you typing anything:
- **Bash hook no longer writes over your prompt.** The detached handler wrote straight to the console device, racing the shell's prompt draw and your own typing. It now buffers into a per-spawn speech file and prints it at the next prompt, the same mechanism the PowerShell hook has used since 0.5.2. Each session only ever prints speech files it claimed itself, so two open terminals never steal each other's messages.
- **No more deep-memory hint on typos.** Repeating a misspelled command no longer asks you to wrap the misspelling in `rocky run`. Detected by exit 127, the command-not-found code Bash sends natively and that the PowerShell hook now reports for a command PowerShell could not find. Only command-not-found is covered — a missing *file* is indistinguishable from an ordinary failure without stderr, and the passive handler never receives stderr.
- **`rocky hook status` now says when your installed hook is out of date** and names `rocky hook install` as the fix. Hook protocol version moves to 0.4.0. Existing installs keep the old behaviour until reinstalled.

## 0.7.1 — 20 August 2026

Release: [v0.7.1](https://github.com/poggufanz/rocky/releases/tag/v0.7.1)

A patch release adding native Git Diff Correlation to Rocky's memory evidence:
- **`rocky why <file> [--diff]` & `rocky how <query> [--diff]`:** Renders bounded, secret-redacted git patches correlated with remembered rationale and mechanism evidence.
- **Git diff resolution with fail-open guarantee:** Correlates via commit SHA (`diff-tree`), timestamp window (`git log -n 1 --since/--until`), or uncommitted working tree diff (`git diff HEAD`). Fails open with `(git diff unavailable)` when outside a repository, when git is not installed, or upon timeout without throwing.
- **MCP Tool enhancements:** `why_file` accepts optional `diff?: boolean` and includes projected bounded diffs.

## 0.7.0 — 20 August 2026

Release: [v0.7.0](https://github.com/poggufanz/rocky/releases/tag/v0.7.0)

A minor release: Rocky now remembers *why*, not just *what* and *how*. Two new evidence kinds, `rationale` and `alias`, join the schema envelope documented in `docs/schema.md`. Stated-rationale evidence arrives through four lanes ranked by fidelity — `log-thinking` from bounded log adapters (Claude Code session transcripts, and DSH session logs where the runtime has zstd), `log-response` as Claude Code's own fallback when a turn has no thinking block (DSH never emits this lane), `notify` from any agent that calls the generic hook endpoint with `--rationale`, and `human` from `rocky why --add`. A deterministic concept lexicon and matcher build a derived, never-persisted concept index over existing memory, surfaced through `rocky concepts`, `rocky concept <id>`, and `rocky concept alias`. `rocky sessions` and `rocky repl` read that same memory as derived work sessions and a single interactive loop, so recall/what/why/how/concepts stop paying a fresh process start per call. A new PreToolUse gate, dispatched through `rocky hook gate-event claude-code` and installed by default from `rocky setup --agent-hooks`, nudges an editing agent to state a rationale once per session per file before an edit, then fails open; it never blocks twice for the same file, and it can be turned off at install with `--no-rationale-gate` or at runtime with `ROCKY_RATIONALE_GATE=off`. Codex has no deny hook, so it reaches the `notify` lane only. Alongside the new capture surfaces, resolution phrasing across `run`, `watch`, `recall`, and `brief` was corrected: Rocky no longer claims "I remember the fix" or offers a circular "you fix with: `<the same command that just failed>`" — a resolution line now says only that some later command succeeded and that the fix method itself was not heard.

### Added

- **`rationale` and `alias` evidence kinds.** `rationale` carries `cwd, agent, rationale_fidelity (raw|summary|none), source (log-thinking|log-response|notify|human), excerpt`, and optional links back to a triple/fix/failure; `alias` carries `alias, concept, action (add|retract)`. Both are append-only, bounded, and redact secrets the same way triples do. Reclaim tombstones now unlink and sweep leftovers after a successful write instead of leaving orphaned lock artifacts behind.
- **Deterministic concept lexicon and matcher (`rocky concepts`, `rocky concept <id>`, `rocky concept alias`).** A fixed lexicon and bounded phrase matcher fold memory into a derived concept index at read time — counts, active aliases, and newest-first evidence per concept. Nothing here is written back into evidence; the index is a replaceable view, matching the schema's derived-data rule. Alias matching and phrase length are bounded; malformed alias arguments and incomplete memory coverage are disclosed, not silently dropped.
- **Bounded JSONL log scanner with adapter offsets, and a Claude Code transcript adapter.** `src/agent/logs/scan.ts` reads a vendor session log from a stored byte offset, capped per read, and restarts cleanly from zero when a log has been truncated since the last scan. `src/agent/logs/claude-code.ts` reads Claude Code's own transcript for thinking and reply lanes; a robust discovery probe compares cwd rather than trusting a path a vendor could have moved.
- **DSH session log adapter, feature-detected (`src/agent/logs/dsh.ts`).** Reads `~/.dsh/sessions/<project>/<session>/session.jsonl.zstd` when the runtime Node ships built-in zstd (Node 22.15+); on an older Node the adapter reports zero discovered logs instead of failing. Decompression runs under a dedicated budget with a tolerant header and a file-descriptor-stable size cap.
- **Rationale capture pipeline with conservative correlation.** New evidence only links to a triple, fix, or failure when the correlation is structurally sound; a merely plausible time-window match is treated as no link rather than a guessed one. Adapter failures are isolated per adapter and never abort the rest of the capture pass.
- **`rocky why --add "<text>"` and per-record source labels.** Lets you teach Rocky your own stated rationale for a file directly, recorded as `agent: "human"`, `source: "human"`, `rationale_fidelity: "summary"`. `rocky why` now shows each rationale's source (`you said` / `agent said` / log-derived) and id alongside its age.
- **Generic agent notify endpoint (`rocky hook agent-event generic --rationale "<text>" [--files a.ts,b.ts]`).** Any agent, without a vendor-specific log adapter, can hand Rocky one line of stated rationale directly; `claude-code` and `codex` gained the same `--rationale`/`--files` flags on their existing endpoints. The notify write path is decoupled from vendor payload parsing, so a malformed vendor argument never blocks a plain rationale notification.
- **PreToolUse rationale gate (`rocky hook gate-event <vendor>`).** A small, generic check registry reads one hook payload from stdin against bounded per-session state under `~/.rocky/gate-state/`, and always exits 0. The one shipped check denies once per session per file when no rationale evidence exists yet for that file, then fails open for later touches of the same file — deny-once, evidence-shaped enforcement, not a hard block. `rocky setup --agent-hooks` installs it by default; `--no-rationale-gate` at install and `ROCKY_RATIONALE_GATE=off` at runtime both opt out. An unrecognized vendor or tool, or a gate-state directory Rocky cannot write to, allows outright rather than blocking.
- **`rocky sessions [n]` and `rocky sessions <index>`.** Lists work sessions derived from memory at read time, grouped by directory and split on a 30-minute gap, newest-first; interpolated evidence fields shown in the detail view are bounded.
- **`rocky repl [--ai]`.** One deterministic loop over the existing recall/what/why/how/concepts/sessions commands, so an interactive session stops paying a fresh process start per lookup. `--ai` passes through only to `recall`/`what`, matching their own opt-in AI behavior; quote-aware tokenizing keeps multi-word arguments intact.
- **`rocky brief` gained repeated-concept and rationale lines, and `rocky stats` gained rationale/alias counts.** Brief now surfaces concepts that recur across the window and ranks which rationale to show by fidelity. `rocky stats` reports rationale counts by fidelity (`raw`/`summary`/`none`) and a remembered-alias count; both stay CLI-only — the MCP `stats` tool's projection deliberately omits `rationaleByFidelity` and `byKind` for now.

### Changed

- **Resolution phrasing across `run`, `watch`, `recall`, and `brief` no longer overclaims.** Rocky confirms only that some later command succeeded for the same reliable identity; he no longer says he remembers the fix, and no longer echoes the failed command back as if it were the fix itself. The mechanism behind a fix stays the agent's own unread history unless a `rationale` record says otherwise.

### Not in this release

- Codex and Gemini log adapters remain deferred. Codex's local session-log format has drifted to a SQLite hybrid since this project last checked it, and Gemini persists no thoughts to read — neither has a `log-thinking` lane; both still reach Rocky only through the universal `notify` lane.
- BYOK annotation, `attest`, and the memory circuit breaker remain deferred, unchanged from 0.6.0.
- `scripts/release-check.mjs`'s `RELEASE_TAG`/`RELEASE_COMMIT` still point at v0.6.0. They are re-pinned to v0.7.0 in a separate commit once the tag exists, so this branch's own CI does not go red before the tag is cut.

## 0.6.0 — 18 August 2026

Release: [v0.6.0](https://github.com/poggufanz/rocky/releases/tag/v0.6.0)

A minor release: validation and accountability surfaces on top of the v0.5 memory. `rocky brief` reads local git history and remembered failures/fixes since your last look and reports what changed, with optional loopback-Ollama narrative polish. `rocky journal` writes one dogfood note at a time to a local, append-only file. `rocky invariants` parses `.rocky/invariants.md` guard blocks with an in-house glob matcher and discloses any glob that currently matches nothing. `rocky stats` gained per-kind record counts, memory age, and journal count. The record schema envelope is documented in `docs/schema.md`, including the reserved `rationale` and `guard` kinds for future writers.

### Added

- **`rocky brief [--since <ref|24h>] [--quiet] [--ai]`.** Deterministic five-block composition — window state, commit churn, remembered failures/fixes, touched invariant guards, and a closing line — scoped to the current directory and a `--since` window that accepts a git ref or a duration (`90m`, `24h`, `7d`), defaulting to 24 hours since the last brief or first run. `--ai` requires exact line-count parity with the deterministic output before accepting loopback-Ollama polish, and falls back to the deterministic text on any mismatch or when Ollama is unavailable. Reads local git log and memory only; `--ai` stays on loopback.
- **`rocky journal "<note>"`.** Appends one line to a local dogfood journal. Local file write only, no network.
- **`rocky invariants`.** Lists remembered invariant notes parsed from `.rocky/invariants.md` and reports which guard globs match zero files in the current tree, so a stale guard doesn't silently protect nothing. Malformed blocks are never silently dropped.
- **Extended `rocky stats`.** Per-kind record counts, memory age, and journal entry count join the existing totals and coverage summary.
- **Schema envelope documentation.** `docs/schema.md` documents the record envelope discriminated by `kind`, including reserved `rationale` and `guard` kinds for writers that don't exist yet.

### Not in this release

- The reserved `rationale` kind has no writer yet — decided during design, tracked for a later release.
- No recall-hit or guard-trigger counter in `rocky stats` yet: no evidence for either is recorded today (journal covers "Rocky helped" moments manually), so the per-kind block will pick both up automatically once a writer exists.
- `scripts/release-check.mjs`'s `RELEASE_TAG`/`RELEASE_COMMIT` still point at v0.5.5. They are re-pinned to v0.6.0 in a separate commit once the tag exists, so this branch's own CI does not go red before the tag is cut.

## 0.5.5 — 18 August 2026

Release: [v0.5.5](https://github.com/poggufanz/rocky/releases/tag/v0.5.5)

A patch release closing the three findings still open from the 0.5.1 and 0.5.3 stress-test audits (`docs/2026-08-17-stress-test-findings-v0-5-1.md`, `docs/2026-08-18-stress-test-findings-v0-5-3.md` in the repo root): recall dying on the exact recurring-error case it exists for, the PowerShell hook ignoring a sandboxed `USERPROFILE`, and v2 error text outside signal lines being unfindable.

### Fixed

- **`rocky recall` lost results the moment the same error was recorded twice.** `queryRecall` counted a token's document frequency once per stored record, but the rare-token floor for small memories is 1 — so the second occurrence of the *same* failure pushed its own distinctive token (`enospc`, a package name, an error code) past "rare", the score fell to plain Jaccard below the cutoff, and recall said nothing matches. One record worked; the recurrence — Rocky's core case — broke it. Document frequency is now counted once per canonical fingerprint, in both `queryRecall` and `searchKnowledge`, so repeats of one failure no longer dilute their own evidence.
- **`rocky hook install`/`uninstall` could write to, or strip the hook from, the real PowerShell profile while `USERPROFILE`/`HOME` pointed at a sandbox.** The host probe asks `powershell.exe`/`pwsh.exe` for `$PROFILE` directly, and that answer never passed through `homedir()`, so a sandboxed environment (CI, stress harnesses) silently reached the real profile — reproduced for real during the 0.5.1 stress test. Every probed host is now admitted only when its profile resolves under the active home directory; a host outside it is dropped with a one-line disclosure instead of silently vanishing. Setups whose profile legitimately lives outside home (Group-Policy Folder Redirection onto a file share) can opt back in explicitly with `ROCKY_HOOK_ALLOW_PROFILE_OUTSIDE_HOME=1`, which is also disclosed. The `ROCKY_TEST_POWERSHELL_HOSTS` test seam keeps its existing precedence.
- **Error detail outside signal lines was unfindable for current-format records.** A v2 record's excerpt was never indexed as recall evidence, so a line like `npm ERR! No matching version found for left-pad@^99.0.0` — no signal word, so no signature line — left `rocky recall "left-pad"` empty even though the excerpt stored the name. v2 non-hook excerpts now feed retrieval evidence under the same bounded token budget; hook-origin records and unproven legacy v1 excerpts stay excluded, exactly as before.
- **The new containment tests spoke Windows paths to POSIX filesystems.** First CI round after the guard landed was red on ubuntu/macos and green on Windows: a literal `C:\Users\...\OneDrive\...` is a single path segment on POSIX, inverting three fixture expectations. Containment fixtures are now written in each platform's own path dialect; drive-letter and backslash-normalization semantics stay Windows-literal and skip elsewhere.

### Not in this release

- `scripts/release-check.mjs`'s `RELEASE_TAG`/`RELEASE_COMMIT` still point at v0.5.4. They are re-pinned to v0.5.5 in a separate commit once the tag exists, so this branch's own CI does not go red before the tag is cut.

## 0.5.4 — 18 August 2026

Release: [v0.5.4](https://github.com/poggufanz/rocky/releases/tag/v0.5.4)

A patch release. `rocky hook install` could install the Windows-only PowerShell hook into a non-Windows user's shell profile — a defect shipped in both 0.5.2 and 0.5.3. It is fixed here, alongside a test-only flake in the release suite found while verifying the fix.

### Fixed

- **`rocky hook install` could install the Windows-only PowerShell hook on Linux and macOS.** `detectPwshHost()` in `src/commands/hook.ts` probed for a `pwsh` binary with no platform gate, unlike its `detectWindowsPowerShellHost()` sibling. PowerShell 7 (`pwsh`) is a real, cross-platform binary — it ships preinstalled on GitHub's hosted `ubuntu-latest` and `macos-latest` runners and is common on developer machines that use PowerShell as a cross-platform shell — so on any of those hosts, `rocky hook install` would genuinely try to write the Windows-only `$PROFILE` hook. This shipped broken in both 0.5.2 and 0.5.3. The same missing gate also let three real-host PowerShell tests run on Linux and macOS instead of being skipped there, which is how the defect was caught: CI was red on every POSIX job and green only on Windows. `detectPwshHost()` now gates on `process.platform === "win32"` first, matching `detectWindowsPowerShellHost()`.
- **A memory-settling wait in the release test suite could pass one record short.** `readMemoryRecordsSettled` declared a memory file settled as soon as two consecutive polls read identical content, with no notion of how many records the scenario actually expected, so a still-in-flight detached write could read as "done" a record early. Test-only; nothing shipped changed. It now waits for a known record floor before declaring settled. Reproduced under synthetic load at 4 failures in 20 runs before the fix, 20 of 20 passing after.

### Not in this release

- `scripts/release-check.mjs`'s `RELEASE_TAG`/`RELEASE_COMMIT` still point at v0.5.3. They are re-pinned to v0.5.4 in a separate commit once the tag exists, so this branch's own CI does not go red before the tag is cut.

## 0.5.3 — 18 August 2026

Release: [v0.5.3](https://github.com/poggufanz/rocky/releases/tag/v0.5.3)

A patch release: hand verification of 0.5.2 on a real Windows console, rather than through the automated suite, found three defects that the automated suite and seven prior reviews had missed. All three are fixed here.

### Fixed

- **`rocky hook install` failed outright on Windows PowerShell whenever `$PROFILE`'s parent directory did not exist** — the default state for anyone who never customized that profile, so the hook could not be installed at all on the primary dogfood shell. The failure message also blamed disk space or permissions, sending a user to check the wrong thing. `hook install` now creates that parent directory before writing, and a genuine write failure now gets its own message distinct from a missing directory.
- **The detached hook child's console write could collide with your prompt or your own typing.** Because the child that speaks Rocky's line runs detached from the shell, its write to the console had no guaranteed order against the next prompt being drawn: the line could land after the prompt, get truncated mid-sentence, or interleave with text you were actively typing. The child now buffers its speech instead of writing the console directly, and `prompt` drains and prints it, correctly ordered, on the next command — one prompt cycle behind, same as before. Hardening followed: per-session ownership, so a buffered message can never resurface misattributed to an unrelated later session; sanitization on read, so another same-user process cannot inject terminal control sequences into what Rocky "says"; a real encoding fix, since Windows PowerShell 5.1 read the buffered UTF-8 file as the system ANSI codepage and corrupted non-ASCII text; a second, independent encoding fix on the write side for redirected or piped stderr; a symmetric restore of the console's output codepage, so fixing this does not leave a side effect of its own; and pruning of stale buffered files.
- **Records the hook wrote were nearly unfindable through `rocky recall`.** Paths are masked in the stored fingerprint, and hook-origin records carry no stderr, so the searchable surface collapsed to little more than the program name — Rocky could have just spoken about a failure and `recall` would still say nothing matches the words you'd actually type. `recall` now also matches tokens pulled from the raw command text, bypassing path masking for that pass alone while still masking hex, UUIDs, digests, and timestamps, and bounding how many raw tokens a single record can contribute. This is a read-path fix only; nothing about what gets written or fingerprinted changed.

### Known limitations

The `recall` fix above caps raw-command tokens at 12 net-new per record, collected from the end of the command backward. Three narrower, non-regressive gaps were found during review and accepted into this release rather than chased further:

- A command with two distinct paths, like `cp <source> <destination>`, can let the trailing path consume the whole token budget and starve out a distinctive fragment near the front. Neither path was findable before this fix, so this is a partial win, not a loss — but the benefit skews toward commands with the distinctive part near the end.
- The 12-token cap counts matches, not insertions — one raw match can still contribute more than 12 net-new entries once it is split on `-`/`_`/`.`, so the ceiling is a soft bound rather than the firm one it was meant to be.
- Raw-command tokens feed the same rareness accounting recall already uses elsewhere, which could in principle dilute another candidate's protection under the rare-token floor. This was reasoned through and not reproduced.

Full detail, including how each was found, is in `docs/superpowers/validation/2026-08-18-powershell-manual-checklist-findings.md`.

### Not in this release

- The write side of loosening fix-link candidates — the `sequence` basis, dropping the same-base-program requirement from candidate selection, and the 5-link cap that goes with it — still is not shipped. `sequence` has been readable since 0.5.2; no version writes it yet.
- `scripts/release-check.mjs`'s `RELEASE_TAG`/`RELEASE_COMMIT` still point at v0.5.2. They are re-pinned to v0.5.3 in a separate commit once the tag exists, so this branch's own CI does not go red before the tag is cut.

## 0.5.2 — 17 August 2026

Release: [v0.5.2](https://github.com/poggufanz/rocky/releases/tag/v0.5.2)

A patch release: it repairs a read path already promised by 0.5.1's memory model and by the README, and it lands the PowerShell hook. No new record shape is written by this release.

### Added

- **PowerShell hook.** `rocky hook install`/`uninstall`/`status` now cover PowerShell 5.1 and 7.x, alongside the existing Bash/WSL hook. It installs one idempotent managed block into `$PROFILE`, overriding `prompt` to observe a command's result right after it finishes — the same failure/fix memory the Bash hook keeps, without a wrapper. It cannot ask for confirmation before a dangerous command the way the Bash hook does, because `prompt` never sees a command before it runs. Because `prompt` fires after a command's own stderr is already gone, PowerShell-hook failures are fingerprinted from the command text alone (the same fallback the CLI has used since 0.4.0) and are recorded without stderr, so evidence from this surface reads weaker than evidence from `rocky run`. `$LASTEXITCODE` and `$?` always reflect your own command; the one disclosed side effect is a suppressed synthetic entry Rocky pushes onto `$Error[0]`, documented in the README and in `rocky hook status`.
- The lock-fairness change already sitting on `main` since before this branch, now included in a release for the first time: waiters queue by ticket, and the `busy` deadline bounds time without progress rather than total time spent waiting in the queue.

### Fixed

- **Association evidence Rocky already wrote now actually reaches you.** `resolveFixOnSuccess` has written weak-evidence `AssociationRecord`s since 0.3.0, but nothing read them back: `run` and `watch` printed `no fix in memory yet` and `recall` skipped them entirely, even when memory held a candidate. A new `possibleFixesForFailure` read (`src/core/memory-query.ts`) surfaces the newest such candidate as one explicitly hedged line — `no confirmed fix. but after error, you run this: ...` — across `run`, `watch`, and `recall`. It never overrides or duplicates a confirmed fix, and never shows more than one candidate at a time.
- **A `FixLink` with an unrecognized `basis` no longer loses its record.** The memory reader and both MCP fix-link readers now treat any `basis` outside the currently known set as the weakest possible evidence — readable, never `confirmed`, and never dropped. Previously an unfamiliar `basis` value caused the whole record to be discarded, which meant a reader on this version would have lost data the moment a newer Rocky started writing a `basis` value it didn't recognize yet.
- Native Windows hook speech (`sayTty`/`detailTty`) wrote to `/dev/tty`, which does not exist on native Windows, so every hook-handler line Rocky spoke there was silently swallowed. Now routed through `\\.\CON`.

### Not in this release

- The write side of loosening fix-link candidates — a new `sequence` basis, dropping the same-base-program requirement from candidate selection, and the 5-link cap that goes with it — is **not** shipped in 0.5.2. It waits for the tolerant reader above to circulate first: writing looser links before that would let a reader still on 0.5.0 or 0.5.1 silently drop the very records this release exists to protect. That writer lands in a later release once the tolerant reader has had time to spread.
- `scripts/release-check.mjs`'s `RELEASE_TAG`/`RELEASE_COMMIT` still point at v0.5.1. They are re-pinned to v0.5.2 in a separate commit once the tag exists, so this branch's own CI does not go red before the tag is cut.

## 0.5.1 — 17 August 2026

Release: [v0.5.1](https://github.com/poggufanz/rocky/releases/tag/v0.5.1)

### Fixed

- Hull checks now distinguish a verified clean result from an uninspected workspace, preserve findings from completed ranges when a later range fails, and reject malformed Git evidence instead of treating it as clean.
- Bounded Git patch, numstat, and name-only framing validation now covers ordinary text, binary, rename/copy, mode/type, symlink, submodule, quoted-path, and SHA-1/SHA-256 output without blocking the event loop or trusting unsupported extraction.
- Memory, MCP, teaching, and model surfaces now keep bounded evidence, privacy, deadlines, and incomplete coverage explicit across concurrent and degraded paths.
- Setup health/removal and package smoke paths now report actual cross-platform process and host state, including native Windows executable seams.

### Changed

- Release metadata, documentation, and security support policy now identify 0.5.1 as the current package line. Runtime dependencies remain at zero.

## 0.5.0 — 14 August 2026

Release: [v0.5.0](https://github.com/poggufanz/rocky/releases/tag/v0.5.0)

### Added

- Plan 01 Nervous System schema and private bounded event spool for Claude Code and Codex hooks.
- Claude Code prompt, edit-path, capped-excerpt, and stated-rationale capture; Codex modern and notify hook adapters.
- Redacted intent → rationale → mechanism triple annotation with deterministic degraded fallback, optional loopback Ollama compaction, and one passive label.
- Consent-gated Claude Code agent-hook setup, printed manual Codex TOML with `/hooks` trust guidance, and Claude-only uninstall/status commands.
- Plan 02 dictionary surfaces: `what`, `how`, `why`, `digest`, `quiz`, and filtered JSONL `export`, with deterministic lookup and optional local-Ollama ranking for `what --ai`.
- Ollama-gated ambiguity advice after an intent append, detached and non-blocking, plus passive labels at the next shell prompt and in non-quiet `rocky watch`.
- Three bounded read-only MCP knowledge tools: `search_knowledge`, `fetch_record`, and `why_file`, alongside the existing four memory tools.

BYOK annotation, `brief`, `attest`, and the memory circuit breaker did not ship in 0.5.0. They remain deferred unless a later release says otherwise.

## 0.4.0 — 9 August 2026

### Added

- **`rocky check`, the pre-push hull check.** Reads the commits you are about to push and runs three checks: a secret scan over added lines, an existence check for newly added dependencies, and one comprehension question about the riskiest added line. `rocky check --install-hook` installs it as a git `pre-push` hook.
- **The project's first external network egress**, and its only one: a package-existence lookup against `registry.npmjs.org`. Package names only — no versions, no paths, no telemetry. It is gated behind a one-time consent prompt that states exactly that before the first lookup, stored in `~/.rocky/config.json`, and it fails open: an unreachable registry, a redirect, a timeout, a 429 or a 5xx all warn and let the push through. Redirects are not followed, so the request cannot be steered to another host. `--offline` skips it for a run.
- **`note` records** in `memory.jsonl`, holding an answer you gave to a comprehension question. Written in 0.4.0; nothing reads them back yet.

### Fixed

- **Sanitized MCP output leaked credentials.** In the default `sanitized` exposure, any character other than whitespace or `;` in front of a key name defeated redaction — `user:_authToken=…` in an npm config line, `(api_key=…)` in a log — and a bare `password=` or `token=` never matched at all. The entropy fallback could not catch what the key rule missed, because it excluded tokens preceded by `=`, which is exactly where a credential sits. **This affects 0.3.0 and earlier; upgrade if you expose Rocky's memory over MCP.**
- **Silent failures collapsed onto one fingerprint.** A failure whose stderr carried no recognisable error line hashed to the same value as every other such failure, in any project, so Rocky could offer an unrelated command's fix as "I remember this error". Those failures now fall back to a command fingerprint. Existing records keep the fingerprint they were written with, so a previously linked fix stops matching until it is seen again under the new scheme.
- **Ctrl-C was recorded as a failure.** `rocky watch` already skipped exit 130 and 143; `rocky run` and the shell hook did not, so cancelled sessions were filed as unresolved failures. The exit code still passes through untouched.
- **`rocky run <cmd>` reduced to `rocky`** when grading fix links, which could tie a success to an unrelated program's failure.

### Changed

- **Exit codes for `rocky check` say what happened.** Run by hand: `0` nothing found, `1` something found, `2` Rocky could not check — git failed, or the diff was too large to read, so the range went uninspected. Under `--pre-push` a finding exits `3` and only that holds the push; everything else exits `0`, because a broken Rocky must never be the reason you cannot ship.
- `rocky check --help` prints usage instead of running a check, and an unrecognised flag now refuses with exit `2` rather than silently running with it ignored.
- The build restores the executable bit on `dist/index.js`, so a rebuild no longer breaks an already-linked global `rocky`.

## 0.3.0 — 9 August 2026

- `rocky watch` for long-running commands: idle lines, a desktop notification on completion, and a saved stderr tail on failure.
- Memory hardening: config persistence, bounded fix records, recall performance, and honest link-basis reporting.

## 0.2.1 — 8 August 2026

- Scoped npm distribution as `@poggufanz/rocky-cli`, read-only MCP server, consent-based host setup, an optional managed voice skill, and optional loopback Ollama interpretation for recall.

## 0.2.0 — earlier

- Bash/WSL shell hook with wrapper-free failure memory, plus a local guard for dangerous commands.

## 0.1.0 — earlier

- `rocky run` and `rocky recall`: fingerprint a failure, remember what fixed it.
