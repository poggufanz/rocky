import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join, relative } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { redactSecretsAtBoundary, stripInvisibleControls } from "../../core/redact.js";

const fixtureRoot = fileURLToPath(new URL("../../../src/test/fixtures/harnesses/", import.meta.url));
const windowsPath = /\b[a-z]:[\\/]|\\\\[^\\/\s]+[\\/]|(?:^|[\s"'(=;])\/\/[^/\s]/iu;
// Two characters after the slash distinguish paths from switches like /c.
const posixPath = /(?:^|[\s"'(=:;])\/[^/\s"'\\:;)][^\s"'\\:;)]|\bfile:\/\/\//iu;
const email = /[\w.+-]+@[\w-]+(?:\.[\w-]+)+/u;
const googleCredential = /\b(?:AIza[\w-]{35}|ya29\.[\w-]+|1\/\/[\w-]{20,})/u;

function fixtureFiles(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) return fixtureFiles(path);
    return entry.isFile() && /\.jsonl?$/u.test(entry.name) ? [path] : [];
  });
}

function parseJson(text: string, label: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    assert.fail(label + " must be valid JSON");
  }
}

function assertFixtureJson(text: string, label: string): void {
  parseJson(text, label);
  // Scan string literals in the source so overwritten keys remain visible.
  const normalized = text.replace(/"(?:[^"\\]|\\.)*"/gu, (literal) => {
    const value = JSON.parse(literal) as string;
    const decoded = stripInvisibleControls(value);
    assert.ok(!windowsPath.test(decoded) && !posixPath.test(decoded), label + " contains an absolute host path");
    assert.ok(!email.test(decoded), label + " contains an email address");
    assert.ok(!googleCredential.test(decoded) && redactSecretsAtBoundary(value) === value,
      label + " contains a possible credential");
    return JSON.stringify(value);
  });
  assert.ok(redactSecretsAtBoundary(normalized) === normalized, label + " contains a possible credential");
}

test("fixture privacy finds POSIX paths after separators and accepts cmd switches", () => {
  for (const command of [
    "PATH=<WORKSPACE>/bin:/home/alice/bin",
    "PATH=<WORKSPACE>/bin;/Users/alice/bin",
    "HOME=/home/alice",
    "cd '/Users/alice'",
    "cd /home/alice",
  ]) {
    assert.throws(() => assertFixtureJson(JSON.stringify({ command }), "fixture"), /contains an absolute host path/u);
  }
  assert.doesNotThrow(() => assertFixtureJson('{"command":"cmd /c echo ok"}', "fixture"));
});

test("fixture privacy scans values overwritten by duplicate JSON keys", () => {
  for (const source of [
    '{"cwd":"/home/alice","cwd":"<WORKSPACE>"}',
    String.raw`{"cwd":"\u002fhome\u002falice","cwd":"<WORKSPACE>"}`,
  ]) {
    assert.throws(() => assertFixtureJson(source, "fixture"), /contains an absolute host path/u);
  }
});

test("harness fixtures are valid JSON and redact host data", () => {
  const files = fixtureFiles(fixtureRoot);
  assert.ok(files.length > 0, "expected harness fixtures");
  for (const file of files) {
    const text = readFileSync(file, "utf8");
    const label = relative(fixtureRoot, file);
    if (file.endsWith(".jsonl")) {
      for (const [index, line] of text.replace(/\r?\n$/u, "").split(/\r?\n/u).entries()) {
        assertFixtureJson(line, label + ":" + (index + 1));
      }
    } else {
      assertFixtureJson(text, label);
    }
  }
});

test("Gemini CLI replay fixture pairs each observed hook input with JSON stdout", () => {
  const file = "gemini-cli/live-hooks.jsonl";
  const text = readFileSync(join(fixtureRoot, file), "utf8");
  const rows = text.trimEnd().split(/\r?\n/u).map((line, index) => {
    const label = file + ":" + (index + 1);
    const row = parseJson(line, label) as { stdin: { hook_event_name: string }; stdout: string };
    assert.equal(typeof row.stdout, "string");
    assertFixtureJson(row.stdout, label + " stdout");
    return row;
  });
  assert.deepEqual(rows.map(({ stdin }) => stdin.hook_event_name), [
    "SessionStart", "BeforeAgent", "BeforeTool", "AfterTool", "AfterAgent", "SessionEnd",
  ]);
});
