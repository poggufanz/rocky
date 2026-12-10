import test from "node:test";
import assert from "node:assert/strict";
import { globToRegExp, MAX_GLOB_PATTERN_LENGTH, matchesGlob, parseInvariants } from "../core/invariants.js";

test("parseInvariants reads well-formed blocks with optional Why", () => {
  const text = [
    "Invariant: payment may commit at most once",
    "Guarded by: src/payment/**, src/retry-worker.ts",
    "Why: duplicate settlement incident",
    "",
    "Invariant: memory file is append-only",
    "Guarded by: src/core/memory.ts",
  ].join("\n");
  const { notes, errors } = parseInvariants(text);
  assert.equal(errors.length, 0);
  assert.equal(notes.length, 2);
  assert.equal(notes[0].invariant, "payment may commit at most once");
  assert.deepEqual(notes[0].guardedBy, ["src/payment/**", "src/retry-worker.ts"]);
  assert.equal(notes[0].why, "duplicate settlement incident");
  assert.equal(notes[1].why, undefined);
});

test("parseInvariants tolerates unknown lines and keeps later blocks after a broken one", () => {
  const text = [
    "# heading noise",
    "Invariant: block without guard",
    "",
    "Invariant: good block",
    "Guarded by: src/a.ts",
    "random prose line",
  ].join("\n");
  const { notes, errors } = parseInvariants(text);
  assert.equal(notes.length, 1);
  assert.equal(notes[0].invariant, "good block");
  assert.deepEqual(errors, ['block "block without guard" is missing a "Guarded by" line']);
});

test("matchesGlob covers **, *, ? and path separator normalization", () => {
  assert.ok(matchesGlob("src/payment/**", "src/payment/worker/retry.ts"));
  assert.ok(matchesGlob("src/payment/**", "src/payment/index.ts"));
  assert.ok(!matchesGlob("src/payment/**", "src/billing/index.ts"));
  assert.ok(matchesGlob("src/*.ts", "src/index.ts"));
  assert.ok(!matchesGlob("src/*.ts", "src/deep/index.ts"));
  assert.ok(matchesGlob("**/*.test.ts", "src/test/journal.test.ts"));
  assert.ok(matchesGlob("src/?.ts", "src/a.ts"));
  assert.ok(!matchesGlob("src/?.ts", "src/ab.ts"));
  assert.ok(matchesGlob("src/payment/**", "src\\payment\\retry.ts"));
  assert.ok(!matchesGlob("src/index.ts", "src/index_ts"));
});

test("parseInvariants handles CRLF, empty input, and bare headers without losing guards", () => {
  const crlf = parseInvariants("Invariant: a\r\nGuarded by: src/a.ts\r\n");
  assert.equal(crlf.errors.length, 0);
  assert.equal(crlf.notes.length, 1);
  assert.deepEqual(parseInvariants(""), { notes: [], errors: [] });
  const bare = parseInvariants([
    "Invariant: first",
    "Guarded by: a.ts",
    "Invariant:",
    "Guarded by: src/**",
  ].join("\n"));
  assert.equal(bare.notes.length, 1);
  assert.deepEqual(bare.notes[0].guardedBy, ["a.ts"]);
  assert.deepEqual(bare.errors, ['block "(empty)" is missing an "Invariant" line']);
});

test("parseInvariants accumulates duplicate Guarded by lines", () => {
  const { notes, errors } = parseInvariants([
    "Invariant: multi",
    "Guarded by: a.ts",
    "Guarded by: b.ts, c.ts",
  ].join("\n"));
  assert.equal(errors.length, 0);
  assert.deepEqual(notes[0].guardedBy, ["a.ts", "b.ts", "c.ts"]);
});

test("matchesGlob treats **/ as zero or more segments", () => {
  assert.ok(matchesGlob("**/x.ts", "x.ts"));
  assert.ok(matchesGlob("a/**/b", "a/b"));
  assert.ok(matchesGlob("a/**/b", "a/x/y/b"));
});

test("matchesGlob avoids exponential backtracking on adversarial ReDoS patterns", () => {
  const start = performance.now();
  const matched = matchesGlob(
    "*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*b",
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaac",
  );
  const elapsedMs = performance.now() - start;
  assert.equal(matched, false);
  assert.ok(elapsedMs < 50, `expected ReDoS pattern to complete in <50ms, took ${elapsedMs.toFixed(2)}ms`);

  const startGlobstar = performance.now();
  assert.equal(
    matchesGlob(
      `${"a**".repeat(20)}b`,
      `${"a/".repeat(20)}c`,
    ),
    false,
  );
  assert.equal(
    matchesGlob(
      `${"**/a/".repeat(16)}b`,
      `${"a/".repeat(24)}c`,
    ),
    false,
  );
  const elapsedGlobstarMs = performance.now() - startGlobstar;
  assert.ok(elapsedGlobstarMs < 50, `expected globstar ReDoS patterns to complete in <50ms, took ${elapsedGlobstarMs.toFixed(2)}ms`);
});

test("matchesGlob handles normalization, empty inputs, and wildcard edge cases", () => {
  // Leading ./ and Windows backslash normalization on both pattern and path
  assert.ok(matchesGlob("./src/a.ts", "src/a.ts"));
  assert.ok(matchesGlob("src/a.ts", "./src/a.ts"));
  assert.ok(matchesGlob(".\\src\\payment\\**", "src\\payment\\retry.ts"));
  assert.ok(matchesGlob("src\\*.ts", "./src/index.ts"));

  // Trailing /** vs mid-segment a**b vs collapsed wildcards
  assert.ok(matchesGlob("src/payment/**", "src/payment/"));
  assert.ok(!matchesGlob("src/payment/**", "src/payment"));
  assert.ok(matchesGlob("a**b", "ab"));
  assert.ok(matchesGlob("a**b", "a/x/y/b"));
  assert.ok(matchesGlob("a***b", "a/x/y/b"));
  assert.ok(matchesGlob("**/**/x.ts", "x.ts"));
  assert.ok(matchesGlob("**/**/x.ts", "a/b/x.ts"));
  assert.ok(!matchesGlob("**/x.ts", "/x.ts"));
  assert.ok(!matchesGlob("a/**/b", "a//b"));

  // Leading dots, case-sensitivity, and literal regex metacharacters
  assert.ok(matchesGlob("*.env", ".env"));
  assert.ok(matchesGlob("?.env", "a.env"));
  assert.ok(!matchesGlob("src/A.ts", "src/a.ts"));
  assert.ok(matchesGlob("src/a+b(1)[2]{3}.$foo^bar|baz.ts", "src/a+b(1)[2]{3}.$foo^bar|baz.ts"));

  // Empty patterns and paths
  assert.ok(matchesGlob("", ""));
  assert.ok(!matchesGlob("", "a"));
  assert.ok(!matchesGlob("a", ""));
  assert.ok(matchesGlob("*", ""));
  assert.ok(matchesGlob("**", ""));
  assert.ok(matchesGlob("**/", ""));
});

test("globToRegExp collapses redundant wildcards and enforces pattern length cap", () => {
  assert.equal(globToRegExp("**/**/").source, globToRegExp("**/").source);
  assert.equal(globToRegExp("a***b").source, "^a.*b$");
  assert.equal(globToRegExp("a**/**b").source, "^a.*b$");

  const atLimit = "a".repeat(MAX_GLOB_PATTERN_LENGTH);
  assert.ok(matchesGlob(atLimit, atLimit));
  assert.ok(globToRegExp(atLimit).test(atLimit));

  const overLimit = "a".repeat(MAX_GLOB_PATTERN_LENGTH + 1);
  assert.equal(matchesGlob(overLimit, overLimit), false);
  assert.throws(() => globToRegExp(overLimit), RangeError);
});

test("matchesGlob matches globToRegExp semantics across a matrix of safe patterns", () => {
  const patterns = [
    "",
    "*",
    "**",
    "**/",
    "**/*",
    "src/payment/**",
    "**/*.test.ts",
    "a/**/b",
    "a**b",
    "src/?.ts",
    "./src/*.ts",
    "a/b/**/c/*.ts",
    "**/**/x.ts",
    "a***b",
    "src/index.ts",
  ];
  const paths = [
    "",
    "/",
    "x.ts",
    "/x.ts",
    ".env",
    "ab",
    "a/b",
    "a//b",
    "a/x/y/b",
    "src/a.ts",
    "src/ab.ts",
    "src/index.ts",
    "src/index_ts",
    "./src/index.ts",
    "src/payment",
    "src/payment/",
    "src/payment/index.ts",
    "src/payment/worker/retry.ts",
    "src/test/journal.test.ts",
    "a/b/c/d.ts",
    "a/b/x/y/c/d.ts",
    "a/b/c/d/e.ts",
  ];
  for (const pattern of patterns) {
    const regex = globToRegExp(pattern);
    for (const path of paths) {
      const normalizedPath = path.replace(/\\/g, "/").replace(/^\.\//, "");
      assert.equal(
        matchesGlob(pattern, path),
        regex.test(normalizedPath),
        `mismatch for pattern=${JSON.stringify(pattern)} path=${JSON.stringify(path)}`,
      );
    }
  }
});
