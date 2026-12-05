import assert from "node:assert/strict";
import fs, { existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test, { type TestContext } from "node:test";
import { gateEvent, MAX_INVARIANT_PUSH_BYTES } from "../agent/gate.js";
import { validateOutputLine } from "../ui/phrases.js";

const REL = "src/session.ts";
const SOURCE = "export function refreshToken(session) {\n  return rotateKey(session);\n}\n";
const FRESH_BLOCK = [
  "Id: inv-token",
  "Invariant: Session tokens rotate on every refresh.",
  "Guarded by: src/**/*.ts",
  "Witness: refreshToken, rotateKey",
  "",
].join("\n");

function context(stdout: string): string {
  const result = JSON.parse(stdout) as { hookSpecificOutput?: { additionalContext: string } };
  assert.ok(result.hookSpecificOutput, "expected an advisory");
  return result.hookSpecificOutput.additionalContext;
}

function fixture(t: TestContext, invariants?: string) {
  const temp = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-gate-invariants-")));
  const home = join(temp, "home");
  const cwd = join(temp, "repo");
  mkdirSync(join(cwd, ".git"), { recursive: true });
  mkdirSync(join(cwd, "src"), { recursive: true });
  mkdirSync(home, { recursive: true });
  writeFileSync(join(cwd, REL), SOURCE, "utf8");
  if (invariants !== undefined) {
    mkdirSync(join(cwd, ".rocky"), { recursive: true });
    writeFileSync(join(cwd, ".rocky", "invariants.md"), invariants, "utf8");
  }
  const saved = {
    ROCKY_HOME: process.env.ROCKY_HOME,
    ROCKY_CLARITY_ADVISORY: process.env.ROCKY_CLARITY_ADVISORY,
    ROCKY_INVARIANT_GATE: process.env.ROCKY_INVARIANT_GATE,
  };
  process.env.ROCKY_HOME = home;
  delete process.env.ROCKY_CLARITY_ADVISORY;
  delete process.env.ROCKY_INVARIANT_GATE;
  t.after(() => {
    for (const [key, value] of Object.entries(saved)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
    rmSync(temp, { recursive: true, force: true });
  });

  function edit(filePath = join(cwd, REL), session = "s1", toolName = "Edit"): string {
    const result = gateEvent("claude-code", JSON.stringify({
      tool_name: toolName, tool_input: { file_path: filePath }, session_id: session, cwd,
    }));
    assert.equal(result.exitCode, 0);
    return result.stdout;
  }

  return { home, cwd, edit };
}

test("PreToolUse pushes a fresh matching repo invariant once per session and file", (t) => {
  const f = fixture(t, FRESH_BLOCK);
  const text = context(f.edit());
  assert.equal(text, "rocky: Repo invariant (inv-token): Session tokens rotate on every refresh.");
  assert.ok(Buffer.byteLength(text, "utf8") <= MAX_INVARIANT_PUSH_BYTES + "rocky: ".length);
  assert.deepEqual(validateOutputLine(text), []);
  assert.equal(f.edit(), "{}", "second edit of the same file in the same session stays silent");
  assert.equal(context(f.edit(join(f.cwd, REL), "s2")), text, "a new session sees it again");
  assert.ok(existsSync(join(f.home, "gate-state", "s1.invariants.json")));
});

test("PreToolUse pushes a matching invariant without a witness line", (t) => {
  const f = fixture(t, "Invariant: Keep session handling pure.\nGuarded by: src/session.ts\n");
  assert.equal(context(f.edit(join(f.cwd, REL), "s1", "Write")), "rocky: Repo invariant: Keep session handling pure.");
});

test("PreToolUse stays silent for a non-matching glob", (t) => {
  const f = fixture(t, FRESH_BLOCK.replace("src/**/*.ts", "lib/**/*.ts"));
  assert.equal(f.edit(), "{}");
});

test("PreToolUse stays silent for a non-edit tool", (t) => {
  const f = fixture(t, FRESH_BLOCK);
  assert.equal(f.edit(join(f.cwd, REL), "s1", "Read"), "{}");
});

test("PreToolUse never pushes a drifted repo invariant", (t) => {
  const f = fixture(t, FRESH_BLOCK.replace("refreshToken, rotateKey", "renewLease, revokeLease, sealVault"));
  assert.equal(f.edit(), "{}");
});

test("PreToolUse never pushes memory.jsonl rationale and never opens memory.jsonl", (t) => {
  const f = fixture(t);
  const memory = join(f.home, "memory.jsonl");
  const record = {
    kind: "rationale", id: "human-r1", ts: Date.now() - 1000, v: 1, cwd: f.cwd,
    agent: "human", rationale_fidelity: "raw", source: "human",
    excerpt: "Session tokens rotate on every refresh.", files: [REL],
  };
  writeFileSync(memory, `${JSON.stringify(record)}\n`, "utf8");
  const open = t.mock.method(fs, "openSync");
  syncBuiltinESMExports();
  try {
    assert.equal(f.edit(), "{}");
    assert.equal(open.mock.calls.some(({ arguments: args }) => args[0] === memory), false);
  } finally {
    open.mock.restore();
    syncBuiltinESMExports();
  }
});

test("ROCKY_INVARIANT_GATE=off silences the repo invariant push", (t) => {
  const f = fixture(t, FRESH_BLOCK);
  process.env.ROCKY_INVARIANT_GATE = "off";
  assert.equal(f.edit(), "{}");
  assert.equal(existsSync(join(f.home, "gate-state", "s1.invariants.json")), false);
});

test("a long invariant is truncated at a UTF-8 boundary to the push budget", (t) => {
  const long = `Tokens ${"rotasi€ ".repeat(60)}tail that must not reach the hook`;
  const f = fixture(t, `Id: inv-long\nInvariant: ${long}\nGuarded by: src/**\n`);
  const text = context(f.edit());
  const body = text.slice("rocky: ".length);
  assert.ok(Buffer.byteLength(body, "utf8") <= MAX_INVARIANT_PUSH_BYTES, `${Buffer.byteLength(body, "utf8")}`);
  assert.ok(body.endsWith("..."));
  assert.ok(`Repo invariant (inv-long): ${long}`.startsWith(body.slice(0, -3)));
  assert.ok(!body.includes("tail"));
  assert.ok(!body.includes("�"));
});

test("a cut that lands on whitespace at the budget edge still keeps the ... marker", (t) => {
  // "Repo invariant: " is 16 bytes, so the space before "tail" is byte 241.
  const f = fixture(t, `Invariant: ${"a".repeat(224)} tail\nGuarded by: src/**\n`);
  const body = context(f.edit()).slice("rocky: ".length);
  assert.ok(Buffer.byteLength(body, "utf8") <= MAX_INVARIANT_PUSH_BYTES, `${Buffer.byteLength(body, "utf8")}`);
  assert.ok(body.endsWith("..."), body);
  assert.ok(!body.includes("tail"));
});

test("control characters in an invariant never reach the hook output", (t) => {
  const f = fixture(t, "Invariant: Keep \u001b[31mred\u001b[0m out\u0007 of logs.\nGuarded by: src/**\n");
  const text = context(f.edit());
  assert.doesNotMatch(text, /[\u0000-\u001f\u007f]/u);
  assert.deepEqual(validateOutputLine(text), []);
});
