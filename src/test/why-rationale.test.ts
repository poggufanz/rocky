import test from "node:test";
import assert from "node:assert/strict";
import { Buffer } from "node:buffer";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { MemoryCoverage, MemoryRecord, RationaleRecord, RationaleSource, TripleRecord } from "../core/memory-read.js";
import { computeFileAnchor } from "../core/anchor-status.js";
import { CliUsageError } from "../commands/cli-args.js";
import { rationaleSourceLabel, why } from "../commands/dictionary.js";
import { validateOutputLine } from "../ui/phrases.js";
import { setVerbose } from "./verbose-switch.js";

const WHY_ADD_USAGE = 'rocky why --add "<text>" [--files a.ts,b.ts]';
const WHY_ADD_RECORDED = "Reason recorded as stated by you.";
const noRecordNamesFile = (path: string): string => `No record names "${path}". It is not known whether an agent touched it.`;
const coverageIncompleteLine = (path: string): string => `Coverage is incomplete, so it is not known whether an agent touched "${path}".`;

function freshHome(label: string): void {
  process.env.ROCKY_HOME = realpathSync(mkdtempSync(join(tmpdir(), `rocky-why-${label}-`)));
}

async function storedRationales(): Promise<RationaleRecord[]> {
  const { loadMemory } = await import("../core/memory-read.js");
  return loadMemory().filter((record): record is RationaleRecord => record.kind === "rationale");
}

test("why --add writes human rationale linked to latest failure", async () => {
  process.env.ROCKY_HOME = realpathSync(mkdtempSync(join(tmpdir(), "rocky-why-")));
  const { recordWatchFailure } = await import("../core/memory.js");
  const failure = recordWatchFailure("npm test", 1, "Error: boom", process.cwd());
  const code = why(["--add", "flaky because tmpdir symlink"]);
  assert.equal(code, 0);
  const { loadMemory } = await import("../core/memory-read.js");
  const rec = loadMemory().find((r) => r.kind === "rationale");
  assert.ok(rec);
  assert.equal((rec as { source: string }).source, "human");
  assert.equal((rec as { links?: { failureId?: string } }).links?.failureId, failure.id);
});

test("why --add with empty memory still records unlinked", () => {
  const home = realpathSync(mkdtempSync(join(tmpdir(), "rocky-why2-")));
  process.env.ROCKY_HOME = home;
  assert.equal(why(["--add", "context note"]), 0);
  const stored = JSON.parse(readFileSync(join(home, "memory.jsonl"), "utf8"));
  assert.equal(stored.kind, "rationale");
  assert.equal(stored.source, "human");
  assert.equal(stored.links, undefined);
  assert.equal(Object.hasOwn(stored, "expectedCommand"), false);
});

test("why --add refuses empty text and writes nothing", async () => {
  process.env.ROCKY_HOME = realpathSync(mkdtempSync(join(tmpdir(), "rocky-why3-")));
  assert.equal(why(["--add"]), 1);
  assert.equal(why(["--add", "   "]), 1);
  const spoken: string[] = [];
  assert.equal(why(["--add", "--files", "src/a.ts"], { say: (line) => spoken.push(line) }), 1);
  assert.deepEqual(spoken, ['Missing reason text. Example: rocky why --add "some reason".']);
  const { loadMemory } = await import("../core/memory-read.js");
  assert.equal(loadMemory().some((r) => r.kind === "rationale"), false);
});

test("why --add --files stores a file-scoped reason and skips the recency link", async () => {
  freshHome("files");
  const { recordWatchFailure } = await import("../core/memory.js");
  recordWatchFailure("npm test", 1, "Error: boom", process.cwd());
  const spoken: string[] = [];

  const code = why(["--add", "because", "build", "--files", "src/a.ts,src/b.ts"], { say: (line) => spoken.push(line) });

  assert.equal(code, 0);
  const stored = await storedRationales();
  assert.equal(stored.length, 1);
  assert.equal(stored[0]?.source, "human");
  assert.equal(stored[0]?.excerpt, "because build");
  assert.deepEqual(stored[0]?.files, ["src/a.ts", "src/b.ts"]);
  assert.equal(stored[0]?.links, undefined);
  assert.deepEqual(spoken, [WHY_ADD_RECORDED]);
  assert.deepEqual(validateOutputLine(WHY_ADD_RECORDED), []);
});

test("why --add reads --files from any position and trims its comma list", async () => {
  freshHome("grammar");

  const code = why(["--add", "--files", " src/a.ts , ,src/b.ts,", "because", "build"], { say: () => undefined });

  assert.equal(code, 0);
  const stored = await storedRationales();
  assert.equal(stored.length, 1);
  assert.equal(stored[0]?.excerpt, "because build");
  assert.deepEqual(stored[0]?.files, ["src/a.ts", "src/b.ts"]);
});

test("why --add --files without a usable path is a usage error and writes nothing", async () => {
  freshHome("usage");
  const spoken: string[] = [];
  const cases: ReadonlyArray<{ argv: string[]; message: string }> = [
    { argv: ["--add", "x", "--files"], message: "--files needs a path" },
    { argv: ["--add", "x", "--files", ""], message: "--files needs a path" },
    { argv: ["--add", "x", "--files", "   "], message: "--files needs a path" },
    { argv: ["--add", "x", "--files", " , ,"], message: "--files needs a path" },
    { argv: ["--add", "x", "--files", "--diff"], message: "--files needs a path" },
    { argv: ["--add", "x", "--files", "a.ts", "--files", "b.ts"], message: "unexpected option: --files" },
  ];

  for (const { argv, message } of cases) {
    assert.throws(
      () => why(argv, { say: (line) => spoken.push(line) }),
      (error: unknown) => error instanceof CliUsageError && error.message === message && error.usage === WHY_ADD_USAGE,
      argv.join(" "),
    );
  }

  assert.deepEqual(spoken, []);
  assert.deepEqual(await storedRationales(), []);
});

test("why --add without --files keeps the recency link to the newest failure", async () => {
  freshHome("text-only");
  const { recordWatchFailure } = await import("../core/memory.js");
  const failure = recordWatchFailure("npm test", 1, "Error: boom", process.cwd());
  const spoken: string[] = [];

  const code = why(["--add", "text only"], { say: (line) => spoken.push(line) });

  assert.equal(code, 0);
  const stored = await storedRationales();
  assert.equal(stored.length, 1);
  assert.equal(stored[0]?.links?.failureId, failure.id);
  assert.equal(stored[0]?.files, undefined);
  assert.deepEqual(spoken, [WHY_ADD_RECORDED]);
});

test("why --add --files with every path dropped keeps the reason and says no file kept", async () => {
  freshHome("dropped");
  const spoken: string[] = [];

  // Parentheses are legal in real paths (Next.js route groups), yet the shared
  // plausibility rule drops them. The line must not blame the path.
  const code = why(["--add", "route group", "--files", "app/(auth)/page.tsx"], { say: (line) => spoken.push(line) });

  assert.equal(code, 0);
  const stored = await storedRationales();
  assert.equal(stored.length, 1);
  assert.equal(stored[0]?.excerpt, "route group");
  assert.equal(stored[0]?.files, undefined);
  assert.equal(stored[0]?.links, undefined);
  assert.deepEqual(spoken, ["Reason recorded. No file was kept."]);
  assert.deepEqual(validateOutputLine(spoken[0] ?? ""), []);
});

test("why --add --files keeps the plausible paths when only some are dropped", async () => {
  freshHome("partial");
  const spoken: string[] = [];

  const code = why(["--add", "route group", "--files", "src/a.ts,app/(auth)/page.tsx"], { say: (line) => spoken.push(line) });

  assert.equal(code, 0);
  const stored = await storedRationales();
  assert.equal(stored.length, 1);
  assert.deepEqual(stored[0]?.files, ["src/a.ts"]);
  assert.deepEqual(spoken, [WHY_ADD_RECORDED]);
});

test("rationaleSourceLabel returns the four plain labels", () => {
  assert.equal(rationaleSourceLabel("log-thinking"), "captured from thinking");
  assert.equal(rationaleSourceLabel("log-response"), "agent said in reply");
  assert.equal(rationaleSourceLabel("notify"), "agent said");
  assert.equal(rationaleSourceLabel("human"), "you said");
});

test("why labels source of every rationale record linked to a matched triple", () => {
  const now = Date.now();
  const path = "src/app.css";
  const triple: TripleRecord = {
    kind: "triple", id: "triple-1", ts: now - 1000, cwd: "/repo", platform: "linux",
    schemaV: 1, agent: "codex", origin: "agent-hook",
    intent: { text: "fix margin" },
    mechanism: {
      files: [{ path, plusMinus: [3, 1], props: ["margin-top"], provenance: "tool-observed" }],
      truncatedFiles: 0, baseline: "captured", coverageStatus: "complete",
    },
  };
  const makeRationale = (id: string, source: RationaleSource, excerpt: string, tripleId = "triple-1"): RationaleRecord => ({
    kind: "rationale", id, ts: now, v: 1, cwd: "/repo",
    agent: source === "human" ? "human" : "claude-code",
    rationale_fidelity: "summary", source, excerpt,
    links: { tripleId },
  });
  const memory: MemoryRecord[] = [
    triple,
    makeRationale("r-think", "log-thinking", "excerpt-think"),
    makeRationale("r-reply", "log-response", "excerpt-reply"),
    makeRationale("r-notify", "notify", "excerpt-notify"),
    makeRationale("r-human", "human", "excerpt-human"),
    makeRationale("r-unlinked", "human", "excerpt-unlinked", "some-other-triple"),
  ];
  const sayLines: string[] = [];
  assert.equal(why([path], {
    load: () => memory,
    say: (line) => sayLines.push(line),
    now,
    cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
  }), 0);
  assert.ok(sayLines.includes("Captured from thinking: excerpt-think"));
  assert.ok(sayLines.includes("Agent said in reply: excerpt-reply"));
  assert.ok(sayLines.includes("Agent said: excerpt-notify"));
  assert.ok(sayLines.includes("You said: excerpt-human"));
  assert.ok(!sayLines.some((line) => line.includes("excerpt-unlinked")));
});

test("why with no linked rationale prints exactly what it printed before this feature", () => {
  const now = Date.now();
  const path = "src/app.css";
  const triple: TripleRecord = {
    kind: "triple", id: "triple-2", ts: now - 1000, cwd: "/repo", platform: "linux",
    schemaV: 1, agent: "codex", origin: "agent-hook",
    intent: { text: "fix margin" },
    mechanism: {
      files: [{ path, plusMinus: [3, 1], props: ["margin-top"], provenance: "tool-observed" }],
      truncatedFiles: 0, baseline: "captured", coverageStatus: "complete",
    },
  };
  const sayLines: string[] = [];
  assert.equal(why([path], {
    load: () => [triple],
    say: (line) => sayLines.push(line),
    now,
    cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
  }), 0);
  assert.deepEqual(sayLines, ["Change recorded. No reason recorded for this change."]);
});

type Sink = (line: string) => void;

/** Both sinks into one list, so a test can pin which line comes before which. */
function orderedSinks() {
  const lines: string[] = [];
  return {
    lines,
    deps: {
      say: (line: string) => { lines.push(`say: ${line}`); },
      out: (line: string) => { lines.push(`out: ${line}`); },
      cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
    },
  };
}

/** A stated reason as `why --add --files` or the notify lane stores it, recorded in this directory. */
function statedReason(input: { id: string; ts: number; source?: RationaleSource; files?: string[]; excerpt?: string }): RationaleRecord {
  const source = input.source ?? "human";
  return {
    kind: "rationale", id: input.id, ts: input.ts, v: 1, cwd: process.cwd(),
    agent: source === "human" ? "human" : "claude-code", rationale_fidelity: "summary", source,
    excerpt: input.excerpt ?? `reason ${input.id}`,
    ...(input.files === undefined ? {} : { files: input.files }),
  };
}

/** One record whose file list was cut short: any path might be hiding behind it. */
function truncatedTriple(ts: number): TripleRecord {
  return {
    kind: "triple", id: "may-hide", ts, cwd: "/repo", platform: "linux", schemaV: 1, agent: "codex", origin: "agent-hook",
    mechanism: {
      files: [{ path: "src/other.ts", plusMinus: [1, 0], props: [], provenance: "tool-observed" }],
      truncatedFiles: 4, baseline: "captured", coverageStatus: "truncated",
    },
  };
}

test("why <file> shows the human reason that why --add --files stored for that file", () => {
  freshHome("show-human");
  assert.equal(why(["--add", "retries stay low", "--files", "src/net.ts"], { say: () => undefined }), 0);

  // No injected `now`: recordRationale stamps Date.now(), so an older `now` would hide the record as future-dated.
  const output = orderedSinks();
  assert.equal(why(["src/net.ts"], output.deps), 0);

  // Memory holds nothing but this reason, so no absence sentence may stand next to it.
  assert.deepEqual(output.lines, ["say: You said: retries stay low", "out:   (just now, human)"]);
});

test("why <file> shows a notify-lane reason that names the file", async () => {
  freshHome("show-notify");
  const { recordRationale } = await import("../core/memory.js");
  recordRationale({
    cwd: process.cwd(), agent: "claude-code", rationale_fidelity: "summary", source: "notify",
    text: "moved retry into client", files: ["src/net.ts"],
  });

  const output = orderedSinks();
  assert.equal(why(["src/net.ts"], output.deps), 0);

  assert.deepEqual(output.lines, ["say: Agent proposed, not reviewed: moved retry into client", "out:   (just now, claude-code)"]);
});

test("why <file> ignores reasons for other files, suffix paths, agent-log reasons, and reasons with no files", () => {
  const now = Date.now();
  const records: MemoryRecord[] = [
    statedReason({ id: "other-file", ts: now - 1000, files: ["src/other.ts"] }),
    statedReason({ id: "suffix", ts: now - 1000, files: ["web/src/net.ts"] }),
    statedReason({ id: "thinking", ts: now - 1000, source: "log-thinking", files: ["src/net.ts"] }),
    statedReason({ id: "unscoped", ts: now - 1000 }),
  ];
  const output = orderedSinks();

  assert.equal(why(["src/net.ts"], { load: () => records, now, ...output.deps }), 0);

  assert.deepEqual(output.lines, [`say: ${noRecordNamesFile("src/net.ts")}`]);
});

test("why <file> prints the coverage disclosure before the stated reason and adds no absence sentence", (t) => {
  setVerbose(t, undefined);
  const now = Date.now();
  const scan: MemoryCoverage = { version: 1, scanned: 3, skipped: 0, truncated: 1, bytesScanned: 10, bytesTotal: 20, complete: false, reason: "file-size-cap" };
  const reason = statedReason({ id: "r1", ts: now - 120_000, files: ["src/net.ts"], excerpt: "retries stay low" });
  const output = orderedSinks();

  assert.equal(why(["src/net.ts"], { load: () => [reason], coverage: () => scan, now, ...output.deps }), 0);

  assert.deepEqual(output.lines, [
    `say: ${coverageIncompleteLine("src/net.ts")}`,
    "out: memory coverage incomplete: The memory file is too large. Only the first record was read; later lines were not read.",
    "say: You said: retries stay low",
    "out:   (2 minutes ago, human)",
  ]);
});

test("why <file> says a possible path was omitted before the stated reason", (t) => {
  setVerbose(t, undefined);
  const now = Date.now();
  const reason = statedReason({ id: "r1", ts: now - 120_000, files: ["src/net.ts"], excerpt: "retries stay low" });
  const output = orderedSinks();

  assert.equal(why(["src/net.ts"], { load: () => [truncatedTriple(now - 60_000), reason], now, ...output.deps }), 0);

  assert.deepEqual(output.lines, [
    `say: ${coverageIncompleteLine("src/net.ts")}`,
    "out: A possible path was omitted.",
    "say: You said: retries stay low",
    "out:   (2 minutes ago, human)",
  ]);
});

test("why <file> keeps the coverage status on the possible path line under ROCKY_VERBOSE", (t) => {
  setVerbose(t, "1");
  const now = Date.now();
  const reason = statedReason({ id: "r1", ts: now - 120_000, files: ["src/net.ts"], excerpt: "retries stay low" });
  const output = orderedSinks();

  assert.equal(why(["src/net.ts"], { load: () => [truncatedTriple(now - 60_000), reason], now, ...output.deps }), 0);

  assert.deepEqual(output.lines, [
    `say: ${coverageIncompleteLine("src/net.ts")}`,
    "out: coverage status: unknown; possible path omitted.",
    "say: You said: retries stay low",
    "out:   (2 minutes ago, human)",
  ]);
});

test("why <file> shows stated reasons after every triple it prints", () => {
  const now = Date.now();
  const hit: TripleRecord = {
    kind: "triple", id: "triple-hit", ts: now - 60_000, cwd: "/repo", platform: "linux", schemaV: 1, agent: "codex", origin: "agent-hook",
    intent: { text: "fix margin" },
    mechanism: {
      files: [{ path: "src/net.ts", plusMinus: [3, 1], props: ["margin-top"], provenance: "tool-observed" }],
      truncatedFiles: 0, baseline: "captured", coverageStatus: "complete",
    },
  };
  const reason = statedReason({ id: "r1", ts: now - 120_000, files: ["src/net.ts"], excerpt: "retries stay low" });
  const output = orderedSinks();

  assert.equal(why(["src/net.ts"], { load: () => [hit, reason], now, ...output.deps }), 0);

  assert.equal(output.lines[0], "say: Change recorded. No reason recorded for this change.");
  assert.deepEqual(output.lines.slice(-2), ["say: You said: retries stay low", "out:   (2 minutes ago, human)"]);
  assert.ok(output.lines.length > 3, output.lines.join("\n"));
});

test("why <file> says nothing of a stated reason when the path is ambiguous", () => {
  const make = (id: string, path: string): TripleRecord => ({
    kind: "triple", id, ts: 100, cwd: "/repo", platform: "linux", schemaV: 1, agent: "codex", origin: "agent-hook",
    rationale: { text: id, tags: [], source: "notify" },
    mechanism: {
      files: [{ path, plusMinus: [1, 0], props: [id], provenance: "tool-observed" }],
      truncatedFiles: 0, baseline: "captured", coverageStatus: "complete",
    },
  });
  const named = statedReason({ id: "named-index", ts: 100, files: ["index.ts"] });
  const output = orderedSinks();

  assert.equal(why(["index.ts"], { load: () => [make("one", "one/index.ts"), make("two", "two/index.ts"), named], now: 100, ...output.deps }), 0);

  assert.ok(output.lines.some((line) => line.includes("matches more than one path")), output.lines.join("\n"));
  assert.equal(output.lines.some((line) => line.includes("named-index")), false, output.lines.join("\n"));
});

test("why <file> shows at most five stated reasons, newest first", () => {
  const now = Date.now();
  const records = Array.from({ length: 7 }, (_, index) =>
    statedReason({ id: `r${index}`, ts: now - (index + 1) * 60_000, files: ["src/net.ts"] }));
  const said: string[] = [];

  assert.equal(why(["src/net.ts"], {
    load: () => records,
    now,
    say: (line) => said.push(line),
    out: () => undefined,
    cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
  }), 0);

  assert.deepEqual(said, ["r0", "r1", "r2", "r3", "r4"].map((id) => `You said: reason ${id}`));
});

test("why <file> keeps a hostile stated reason bounded, terminal-safe, and question-free", () => {
  const now = Date.now();
  const hostile = statedReason({
    id: "hostile", ts: now - 1000, files: ["src/net.ts"],
    excerpt: `why?\u001b[31m\nsecond line\u0007${"r".repeat(8_000)}`,
  });
  const output = { said: [] as string[], detail: [] as string[] };

  assert.equal(why(["src/net.ts"], {
    load: () => [hostile],
    now,
    say: (line) => output.said.push(line),
    out: (line) => output.detail.push(line),
    cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
  }), 0);

  assert.equal(output.said.length, 1);
  assert.ok(output.said[0]?.startsWith("You said: why"), output.said[0]);
  for (const line of [...output.said, ...output.detail]) {
    assert.ok(!line.includes("?"), JSON.stringify(line));
    assert.ok(!line.includes("\u001b"), JSON.stringify(line));
    assert.ok(!/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(line), JSON.stringify(line));
    assert.ok(Buffer.byteLength(line, "utf8") <= 512, JSON.stringify(line));
  }
});

test("why gates linked rationales by standing and shows hidden ones under --all with standing notes", () => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), "rocky-why-linked-gate-")));
  const previousCwd = process.cwd();
  try {
    mkdirSync(join(dir, ".git"), { recursive: true });
    mkdirSync(join(dir, "src"), { recursive: true });
    mkdirSync(join(dir, ".rocky"), { recursive: true });
    writeFileSync(join(dir, "src", "app.ts"), "export const ACTIVE_LIMIT = 5;\n", "utf8");
    writeFileSync(
      join(dir, ".rocky", "invariants.md"),
      [
        "# Repo invariants",
        "",
        "Id: inv-active-limit",
        "Invariant: ACTIVE_LIMIT stays positive",
        "Guarded by: src/app.ts",
        "Witness: ACTIVE_LIMIT",
        "Promoted-from: r-promoted-inv",
        "",
      ].join("\n"),
      "utf8",
    );
    process.chdir(dir);
    const now = Date.now();
    const triple: TripleRecord = {
      kind: "triple", id: "triple-gate-1", ts: now - 10_000, cwd: dir, platform: "linux",
      schemaV: 1, agent: "codex", origin: "agent-hook",
      intent: { text: "adjust active limit" },
      mechanism: {
        files: [{ path: "src/app.ts", plusMinus: [1, 1], props: ["ACTIVE_LIMIT"], provenance: "tool-observed" }],
        truncatedFiles: 0, baseline: "captured", coverageStatus: "complete",
      },
    };
    const memory: MemoryRecord[] = [
      triple,
      {
        kind: "rationale", id: "r-active", ts: now - 9_000, v: 1, cwd: dir,
        agent: "claude-code", rationale_fidelity: "summary", source: "notify",
        excerpt: "active linked note stays visible",
        links: { tripleId: triple.id },
      },
      {
        kind: "rationale", id: "r-stale", ts: now - 8_000, v: 1, cwd: dir,
        agent: "claude-code", rationale_fidelity: "summary", source: "propose",
        excerpt: "stale linked note about removed legacy symbol",
        links: { tripleId: triple.id },
        citations: [{ path: "src/app.ts", snippetHash: "e".repeat(32), witnessTokens: ["LEGACY_ONE", "LEGACY_TWO"] }],
      },
      {
        kind: "rationale", id: "r-retired", ts: now - 7_000, v: 1, cwd: dir,
        agent: "claude-code", rationale_fidelity: "summary", source: "notify",
        excerpt: "retired linked note",
        links: { tripleId: triple.id },
      },
      {
        kind: "rationale", id: "r-retire-ev", ts: now - 6_500, v: 1, cwd: dir,
        agent: "human", rationale_fidelity: "raw", source: "retire",
        excerpt: "retire r-retired", target: "r-retired",
        links: { tripleId: triple.id },
      },
      {
        kind: "rationale", id: "r-superseded", ts: now - 6_000, v: 1, cwd: dir,
        agent: "claude-code", rationale_fidelity: "summary", source: "notify",
        excerpt: "superseded linked note",
        links: { tripleId: triple.id },
      },
      {
        kind: "rationale", id: "r-supersede-ev", ts: now - 5_500, v: 1, cwd: dir,
        agent: "human", rationale_fidelity: "raw", source: "supersede",
        excerpt: "supersede r-superseded", target: "r-superseded", supersededBy: "r-active",
      },
      {
        kind: "rationale", id: "r-promoted-local", ts: now - 5_000, v: 1, cwd: dir,
        agent: "human", rationale_fidelity: "summary", source: "human",
        excerpt: "locally promoted linked note",
        links: { tripleId: triple.id },
      },
      {
        kind: "rationale", id: "r-promote-ev", ts: now - 4_500, v: 1, cwd: dir,
        agent: "human", rationale_fidelity: "raw", source: "promote",
        excerpt: "promote r-promoted-local", target: "r-promoted-local",
      },
      {
        kind: "rationale", id: "r-promoted-inv", ts: now - 4_000, v: 1, cwd: dir,
        agent: "human", rationale_fidelity: "summary", source: "human",
        excerpt: "invariant promoted linked note",
        links: { tripleId: triple.id },
      },
      {
        kind: "rationale", id: "r-future", ts: now + 60 * 60 * 1000, v: 1, cwd: dir,
        agent: "human", rationale_fidelity: "summary", source: "human",
        excerpt: "future dated linked note",
        links: { tripleId: triple.id },
      },
    ];

    const run = (argv: string[]) => {
      const said: string[] = [];
      const out: string[] = [];
      assert.equal(why(argv, {
        load: () => memory,
        now,
        say: (line) => said.push(line),
        out: (line) => out.push(line),
        cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
      }), 0);
      for (const line of [...said, ...out]) assert.deepEqual(validateOutputLine(line), [], `violation on: ${line}`);
      return { said, out };
    };

    const plain = run(["src/app.ts"]);
    assert.ok(plain.said.some((l) => l.includes("active linked note stays visible")), plain.said.join("\n"));
    for (const hidden of [
      "stale linked note",
      "retired linked note",
      "superseded linked note",
      "locally promoted linked note",
      "invariant promoted linked note",
      "retire r-retired",
      "future dated linked note",
    ]) {
      assert.equal(plain.said.some((l) => l.includes(hidden)), false, `should hide: ${hidden}`);
    }
    assert.ok(
      plain.said.some((l) => l === "1 recorded reason for this file quotes code that is no longer present. Run rocky why --all src/app.ts to see it."),
      plain.said.join("\n"),
    );

    const all = run(["--all", "src/app.ts"]);
    for (const shown of [
      "active linked note stays visible",
      "stale linked note about removed legacy symbol",
      "retired linked note",
      "superseded linked note",
      "locally promoted linked note",
      "invariant promoted linked note",
    ]) {
      assert.ok(all.said.some((l) => l.includes(shown)), `should show under --all: ${shown}`);
    }
    assert.equal(all.said.some((l) => l.includes("retire r-retired")), false, "lifecycle record must stay skipped under --all");
    assert.equal(all.said.some((l) => l.includes("future dated linked note")), false, "non-operational record must stay skipped under --all");
    assert.equal(all.said.some((l) => l.includes("no longer present")), false);
    assert.ok(
      all.out.includes("  (src/app.ts changed since recorded; 0/2 cited tokens present)"),
      all.out.join("\n"),
    );
  } finally {
    process.chdir(previousCwd);
    rmSync(dir, { recursive: true, force: true });
  }
});

test("why deduplicates hiddenStale across file-scoped and linked rationales and honors proposedSupersedes", () => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), "rocky-why-linked-dedup-")));
  const previousCwd = process.cwd();
  try {
    mkdirSync(join(dir, "src"), { recursive: true });
    writeFileSync(join(dir, "src", "app.ts"), "export const FRESH_LIMIT = 10;\n", "utf8");
    const freshAnchor = computeFileAnchor(dir, "src/app.ts")!;
    process.chdir(dir);
    const now = Date.now();
    const triple: TripleRecord = {
      kind: "triple", id: "triple-dedup-1", ts: now - 10_000, cwd: dir, platform: "linux",
      schemaV: 1, agent: "codex", origin: "agent-hook",
      intent: { text: "update limit" },
      mechanism: {
        files: [{ path: "src/app.ts", plusMinus: [1, 1], props: ["FRESH_LIMIT"], provenance: "tool-observed" }],
        truncatedFiles: 0, baseline: "captured", coverageStatus: "complete",
      },
    };
    const memory: MemoryRecord[] = [
      triple,
      {
        kind: "rationale", id: "r-dual-stale", ts: now - 8_000, v: 1, cwd: dir,
        agent: "claude-code", rationale_fidelity: "summary", source: "propose",
        excerpt: "dual file-scoped and linked stale note",
        files: ["src/app.ts"],
        links: { tripleId: triple.id },
        citations: [{ path: "src/app.ts", snippetHash: "e".repeat(32), witnessTokens: ["GONE_A", "GONE_B"] }],
      },
      {
        kind: "rationale", id: "r-replaced-stale", ts: now - 7_000, v: 1, cwd: dir,
        agent: "claude-code", rationale_fidelity: "summary", source: "propose",
        excerpt: "stale linked note covered by replacement",
        links: { tripleId: triple.id },
        citations: [{ path: "src/app.ts", snippetHash: "e".repeat(32), witnessTokens: ["OLD_X", "OLD_Y"] }],
      },
      {
        kind: "rationale", id: "r-replacement", ts: now - 6_000, v: 1, cwd: dir,
        agent: "claude-code", rationale_fidelity: "summary", source: "propose",
        excerpt: "FRESH_LIMIT replaces old ceiling",
        files: ["src/app.ts"],
        anchors: [freshAnchor],
        proposedSupersedes: "r-replaced-stale",
      },
    ];
    const said: string[] = [];
    const out: string[] = [];
    assert.equal(why(["src/app.ts"], {
      load: () => memory,
      now,
      say: (line) => said.push(line),
      out: (line) => out.push(line),
      cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
    }), 0);
    assert.equal(said.some((l) => l.includes("dual file-scoped and linked stale note")), false);
    assert.equal(said.some((l) => l.includes("stale linked note covered by replacement")), false);
    assert.ok(
      said.some((l) => l === "1 recorded reason for this file quotes code that is no longer present. Run rocky why --all src/app.ts to see it."),
      said.join("\n"),
    );
  } finally {
    process.chdir(previousCwd);
    rmSync(dir, { recursive: true, force: true });
  }
});
