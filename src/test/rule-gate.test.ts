import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, it, type TestContext } from "node:test";
import { computeFileAnchor } from "../core/anchor-status.js";
import type { MemoryRecord, RationaleRecord } from "../core/memory-read.js";
import { DEFAULT_MAX_IN_WINDOW, extractClaimSymbols, extractWitnessTokens, validateRuleProposal, type ProposalInput } from "../core/rule-gate.js";
import { explainContentHash } from "../core/teach.js";

const NOW = 1_800_000_000_000;
const CACHE_SRC = [
  "import { Buffer } from \"node:buffer\";",
  "",
  "export const OVER_LIMIT_MARKER = '.spindle/over-limit-reminder';",
  "export function shouldRemind(size: number, cacheMaxEntries: number): boolean {",
  "  return size > 2 * cacheMaxEntries;",
  "}",
  "",
].join("\n");
const TEST_SRC = "assert.equal(shouldRemind(21, 10), true);\n";
const CLAIM = "The reminder fires only past 2 * cacheMaxEntries so small caches never write the marker.";
const PLAIN_CLAIM = "The reminder fires past 2 * cacheMaxEntries so small caches stay quiet and skip the marker.";
const QUOTE = "return size > 2 * cacheMaxEntries;";

function withRepo(fn: (dir: string) => void): void {
  const dir = mkdtempSync(join(tmpdir(), "rocky-rule-gate-"));
  try {
    mkdirSync(join(dir, "src", "test"), { recursive: true });
    writeFileSync(join(dir, "src", "cache.ts"), CACHE_SRC, "utf8");
    writeFileSync(join(dir, "src", "test", "cache.test.ts"), TEST_SRC, "utf8");
    fn(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

function proposal(overrides: Partial<ProposalInput> = {}): ProposalInput {
  return {
    claim: PLAIN_CLAIM,
    files: ["src/cache.ts"],
    quotes: [{ path: "src/cache.ts", text: QUOTE }],
    ...overrides,
  };
}

function rationale(dir: string, overrides: Partial<RationaleRecord> = {}): RationaleRecord {
  return {
    kind: "rationale",
    id: "rat-1",
    ts: NOW - 1000,
    v: 1,
    cwd: dir,
    agent: "generic",
    rationale_fidelity: "raw",
    source: "propose",
    excerpt: PLAIN_CLAIM,
    files: ["src/cache.ts"],
    ...overrides,
  };
}

function rejectCode(result: ReturnType<typeof validateRuleProposal>): string | undefined {
  return result.ok ? undefined : result.code;
}

describe("rule gate (M3-A)", () => {
  it("accepts a verbatim quote and returns pointers only, never the quoted text", () => {
    withRepo((dir) => {
      const result = validateRuleProposal(proposal(), { cwd: dir, records: [], now: NOW });
      assert.equal(result.ok, true, JSON.stringify(result));
      if (!result.ok) return;
      assert.equal(result.excerpt, PLAIN_CLAIM);
      assert.deepEqual(result.files, ["src/cache.ts"]);
      assert.equal(result.anchors.length, 1);
      assert.deepEqual(result.anchors[0], computeFileAnchor(dir, "src/cache.ts"));
      assert.equal(result.citations.length, 1);
      const citation = result.citations[0]!;
      assert.equal(citation.path, "src/cache.ts");
      assert.equal(citation.lineStart, 5);
      assert.equal(citation.lineEnd, 5);
      assert.match(citation.snippetHash, /^[0-9a-f]{32}$/u);
      assert.equal(citation.snippetHash, explainContentHash(QUOTE));
      assert.deepEqual(citation.witnessTokens, ["cacheMaxEntries"]);
      assert.equal("text" in citation, false);
      assert.equal(JSON.stringify(result).includes(QUOTE), false);
      assert.equal(result.proposedSupersedes, undefined);
    });
  });

  it("matches across collapsed whitespace and reports the exact multi-line span", () => {
    withRepo((dir) => {
      const quote = "cacheMaxEntries: number): boolean { return size > 2";
      const result = validateRuleProposal(proposal({ quotes: [{ path: "src\\cache.ts", text: quote }], files: ["./src/cache.ts"] }), {
        cwd: dir, records: [], now: NOW,
      });
      assert.equal(result.ok, true, JSON.stringify(result));
      if (!result.ok) return;
      assert.deepEqual(result.files, ["src/cache.ts"]);
      assert.equal(result.citations[0]!.lineStart, 4);
      assert.equal(result.citations[0]!.lineEnd, 5);
    });
  });

  it("G1: rejects a quote containing a secret", () => {
    withRepo((dir) => {
      const secret = `const awsKey = "AKIA${"ABCDEFGHIJKLMNOP"}";`;
      writeFileSync(join(dir, "src", "keys.ts"), `${secret}\n`, "utf8");
      const result = validateRuleProposal(proposal({
        claim: "The awsKey constant pins the deploy account used by OVER_LIMIT_MARKER uploads.",
        files: ["src/keys.ts"],
        quotes: [{ path: "src/keys.ts", text: secret }],
      }), { cwd: dir, records: [], now: NOW });
      assert.equal(rejectCode(result), "secret_in_quote");
      assert.equal(JSON.stringify(result).includes("AKIA"), false);
    });
  });

  it("G2: rejects claims outside 40..440 bytes without truncating", () => {
    withRepo((dir) => {
      const ctx = { cwd: dir, records: [], now: NOW };
      assert.equal(rejectCode(validateRuleProposal(proposal({ claim: "Uses cacheMaxEntries." }), ctx)), "invalid_claim_bounds");
      const long = validateRuleProposal(proposal({ claim: "cacheMaxEntries ".repeat(30) }), ctx);
      assert.equal(rejectCode(long), "invalid_claim_bounds");
      assert.equal("excerpt" in long, false);
    });
  });

  it("G2: rejects invalid files, quotes, and supersedes ids", () => {
    withRepo((dir) => {
      const ctx = { cwd: dir, records: [], now: NOW };
      assert.equal(rejectCode(validateRuleProposal(proposal({ files: [] }), ctx)), "invalid_files");
      assert.equal(rejectCode(validateRuleProposal(proposal({ files: ["a.ts", "b.ts", "c.ts", "src/cache.ts"] }), ctx)), "invalid_files");
      assert.equal(rejectCode(validateRuleProposal(proposal({ files: ["../outside.ts"] }), ctx)), "invalid_files");
      assert.equal(rejectCode(validateRuleProposal(proposal({ files: ["/etc/passwd"] }), ctx)), "invalid_files");
      assert.equal(rejectCode(validateRuleProposal(proposal({ files: ["src/ca\u0000che.ts"] }), ctx)), "invalid_files");
      assert.equal(rejectCode(validateRuleProposal(proposal({ files: ["./"] }), ctx)), "invalid_files");
      assert.equal(rejectCode(validateRuleProposal(proposal({ files: ["src/cache.ts", "./"] }), ctx)), "invalid_files");
      assert.equal(rejectCode(validateRuleProposal(proposal({ files: ["src/cache.ts", "src/missing.ts"] }), ctx)), "invalid_files");
      assert.equal(rejectCode(validateRuleProposal(proposal({ quotes: [] }), ctx)), "invalid_quotes");
      assert.equal(rejectCode(validateRuleProposal(proposal({ quotes: [{ path: "src/other.ts", text: QUOTE }] }), ctx)), "invalid_quotes");
      assert.equal(rejectCode(validateRuleProposal(proposal({ quotes: [{ path: "src/cache.ts", text: "size > 2" }] }), ctx)), "invalid_quotes");
      assert.equal(rejectCode(validateRuleProposal(proposal({ supersedes: "bad id!" }), ctx)), "invalid_supersedes");
      const ok = validateRuleProposal(proposal({ supersedes: "rat-0" }), ctx);
      assert.equal(ok.ok && ok.proposedSupersedes, "rat-0");
    });
  });

  it("G3: rejects a non-verbatim quote", () => {
    withRepo((dir) => {
      const result = validateRuleProposal(proposal({ quotes: [{ path: "src/cache.ts", text: "return size >= 3 * cacheMaxEntries;" }] }), {
        cwd: dir, records: [], now: NOW,
      });
      assert.equal(rejectCode(result), "quote_not_found");
    });
  });

  it("G3: rejects a file over 1 MiB", () => {
    withRepo((dir) => {
      writeFileSync(join(dir, "src", "big.ts"), `${QUOTE}\n${"x".repeat(1024 * 1024)}`, "utf8");
      const result = validateRuleProposal(proposal({ files: ["src/big.ts"], quotes: [{ path: "src/big.ts", text: QUOTE }] }), {
        cwd: dir, records: [], now: NOW,
      });
      assert.equal(rejectCode(result), "file_too_large");
    });
  });

  it("G3: rejects a symlink escaping the repo root", (t: TestContext) => {
    withRepo((dir) => {
      const outside = mkdtempSync(join(tmpdir(), "rocky-rule-gate-out-"));
      try {
        writeFileSync(join(outside, "leak.ts"), CACHE_SRC, "utf8");
        try {
          symlinkSync(join(outside, "leak.ts"), join(dir, "src", "leak.ts"));
        } catch {
          t.skip("symlink privilege unavailable");
          return;
        }
        const result = validateRuleProposal(proposal({ files: ["src/leak.ts"], quotes: [{ path: "src/leak.ts", text: QUOTE }] }), {
          cwd: dir, records: [], now: NOW,
        });
        assert.equal(rejectCode(result), "unsafe_path");
      } finally {
        rmSync(outside, { recursive: true, force: true });
      }
    });
  });

  it("G4: rejects generic claims that name nothing in the cited code", () => {
    withRepo((dir) => {
      const result = validateRuleProposal(proposal({ claim: "Always validate user input carefully before processing data" }), {
        cwd: dir, records: [], now: NOW,
      });
      assert.equal(rejectCode(result), "low_specificity");
    });
  });

  it("G4: a file name alone does not make a claim specific", () => {
    withRepo((dir) => {
      const ctx = { cwd: dir, records: [], now: NOW };
      const files = ["src/cache.ts", "src/test/cache.test.ts"];
      const slop = validateRuleProposal(proposal({ claim: "Always validate user input carefully in cache.ts before processing data." }), ctx);
      assert.equal(rejectCode(slop), "low_specificity");
      const uncited = validateRuleProposal(proposal({
        claim: "Keep cache.test.ts covering shouldRemind before processing user data.",
        files,
      }), ctx);
      assert.equal(rejectCode(uncited), "low_specificity");
      for (const name of ["cacheHelper.ts", "cache_helper.ts"]) {
        writeFileSync(join(dir, "src", name), CACHE_SRC, "utf8");
        const pathOnly = validateRuleProposal(proposal({
          claim: `Validate user input carefully in src/${name} before processing data.`,
          files: [`src/${name}`],
          quotes: [{ path: `src/${name}`, text: QUOTE }],
        }), ctx);
        assert.equal(rejectCode(pathOnly), "low_specificity", name);
      }
      const named = validateRuleProposal(proposal({ claim: "The cache.ts helper keeps shouldRemind pure and side-effect free for callers." }), ctx);
      assert.equal(named.ok, true, JSON.stringify(named));
    });
  });

  it("G4: accepts an unquoted mention of a string-literal witness", () => {
    withRepo((dir) => {
      const quote = "if (mode === \"strict-mode\") return true;";
      writeFileSync(join(dir, "src", "mode.ts"), `export function isStrict(mode: string) {\n  ${quote}\n}\n`, "utf8");
      const result = validateRuleProposal(proposal({
        claim: "Checks run only when mode equals strict-mode so lenient parsing is skipped there.",
        files: ["src/mode.ts"],
        quotes: [{ path: "src/mode.ts", text: quote }],
      }), { cwd: dir, records: [], now: NOW });
      // Passes G4 and stops at G7: the claim is exclusive and no test file is quoted.
      assert.equal(rejectCode(result), "unanchored_exclusive");
      const plain = validateRuleProposal(proposal({
        claim: "Checks run when mode equals strict-mode so lenient parsing is skipped there.",
        files: ["src/mode.ts"],
        quotes: [{ path: "src/mode.ts", text: quote }],
      }), { cwd: dir, records: [], now: NOW });
      assert.equal(plain.ok, true, JSON.stringify(plain));
      assert.deepEqual(plain.ok && plain.citations[0]!.witnessTokens, ["strict-mode"]);
    });
  });

  it("G4: rejects a quote with no witness tokens", () => {
    withRepo((dir) => {
      writeFileSync(join(dir, "src", "plain.ts"), "  return value + other;\n", "utf8");
      const result = validateRuleProposal(proposal({
        claim: "The plain.ts helper adds value and other together for cacheMaxEntries math.",
        files: ["src/plain.ts"],
        quotes: [{ path: "src/plain.ts", text: "return value + other;" }],
      }), { cwd: dir, records: [], now: NOW });
      assert.equal(rejectCode(result), "low_specificity");
    });
  });

  it("G5: rejects a near-duplicate of an active rationale on the same file", () => {
    withRepo((dir) => {
      const existing = rationale(dir, { id: "rat-dup", anchors: [computeFileAnchor(dir, "src/cache.ts")!] });
      const result = validateRuleProposal(proposal(), { cwd: dir, records: [existing], now: NOW });
      assert.equal(rejectCode(result), "duplicate");
      assert.equal(!result.ok && result.existingId, "rat-dup");

      const retire: MemoryRecord = rationale(dir, { id: "rat-ret", source: "retire", agent: "human", target: "rat-dup" });
      assert.equal(validateRuleProposal(proposal(), { cwd: dir, records: [existing, retire], now: NOW }).ok, true);

      const otherFile = rationale(dir, { id: "rat-other", files: ["src/test/cache.test.ts"] });
      assert.equal(validateRuleProposal(proposal(), { cwd: dir, records: [otherFile], now: NOW }).ok, true);

      const stale = rationale(dir, { id: "rat-stale", anchors: [{ path: "src/gone.ts", digest: "0".repeat(32) }] });
      assert.equal(validateRuleProposal(proposal(), { cwd: dir, records: [stale], now: NOW }).ok, true);
    });
  });

  it("G6: caps propose records per cwd in the window (default 15 per 24h)", () => {
    assert.equal(DEFAULT_MAX_IN_WINDOW, 15);
    withRepo((dir) => {
      const recent = [1, 2, 3].map((n) => rationale(dir, { id: `p${n}`, excerpt: `unrelated note ${n}`, files: ["x.ts"] }));
      const ctx = { cwd: dir, now: NOW, maxInWindow: 3 };
      assert.equal(rejectCode(validateRuleProposal(proposal(), { ...ctx, records: recent })), "rate_limited");
      const old = recent.map((r) => ({ ...r, ts: NOW - 25 * 60 * 60 * 1000 }));
      assert.equal(validateRuleProposal(proposal(), { ...ctx, records: old }).ok, true);
      const elsewhere = recent.map((r) => ({ ...r, cwd: join(dir, "elsewhere") }));
      assert.equal(validateRuleProposal(proposal(), { ...ctx, records: elsewhere }).ok, true);
      const human = recent.map((r) => ({ ...r, source: "human" }));
      assert.equal(validateRuleProposal(proposal(), { ...ctx, records: human }).ok, true);

      const fourteen = Array.from({ length: 14 }, (_, i) => rationale(dir, { id: `d${i}`, excerpt: `unrelated note ${i}`, files: ["x.ts"] }));
      assert.equal(validateRuleProposal(proposal(), { cwd: dir, now: NOW, records: fourteen }).ok, true);
      const fifteen = [...fourteen, rationale(dir, { id: "d14", excerpt: "unrelated note 14", files: ["x.ts"] })];
      assert.equal(rejectCode(validateRuleProposal(proposal(), { cwd: dir, now: NOW, records: fifteen })), "rate_limited");
    });
  });

  it("G7: an exclusive claim needs a test-file quote", () => {
    withRepo((dir) => {
      const ctx = { cwd: dir, records: [], now: NOW };
      assert.equal(rejectCode(validateRuleProposal(proposal({ claim: CLAIM }), ctx)), "unanchored_exclusive");
      const result = validateRuleProposal(proposal({
        claim: CLAIM,
        files: ["src/cache.ts", "src/test/cache.test.ts"],
        quotes: [
          { path: "src/cache.ts", text: QUOTE },
          { path: "src/test/cache.test.ts", text: "assert.equal(shouldRemind(21, 10), true);" },
        ],
      }), ctx);
      assert.equal(result.ok, true, JSON.stringify(result));
      if (!result.ok) return;
      assert.equal(result.citations.length, 2);
      assert.equal(result.anchors.length, 2);
      assert.deepEqual(result.citations[1]!.witnessTokens, ["assert.equal", "shouldRemind", "21", "10"]);
    });
  });

  it("extractWitnessTokens keeps identifiers and constants, drops keywords", () => {
    assert.deepEqual(extractWitnessTokens("export const OVER_LIMIT_MARKER = '.spindle/over-limit-reminder';"), [
      "OVER_LIMIT_MARKER",
      ".spindle/over-limit-reminder",
    ]);
    assert.deepEqual(extractWitnessTokens("return await fetchUser(0xFF, \"string\", null, undefined);"), ["fetchUser", "0xFF"]);
    assert.deepEqual(extractWitnessTokens("const value = true; return false;"), []);
    assert.equal(extractWitnessTokens("aaAa1 bbBb2 ccCc3 ddDd4 eeEe5 ffFf6 ggGg7").length, 6);
  });

  it("rejects explicit unknown function calls and backticked symbols in claim, while allowing builtins and present symbols", () => {
    withRepo((dir) => {
      const ctx = { cwd: dir, records: [], now: NOW };
      const unknownCall = validateRuleProposal(proposal({
        claim: "The reminder calls fakeHelper() past 2 * cacheMaxEntries so small caches stay quiet.",
      }), ctx);
      assert.equal(rejectCode(unknownCall), "unknown_claim_symbol");

      const unknownBacktick = validateRuleProposal(proposal({
        claim: "The reminder uses `missingHelper` past 2 * cacheMaxEntries so small caches stay quiet.",
      }), ctx);
      assert.equal(rejectCode(unknownBacktick), "unknown_claim_symbol");

      const validBuiltins = validateRuleProposal(proposal({
        claim: "The reminder keeps shouldRemind() aligned with Math.max(0, cacheMaxEntries) and negative sign (so caches stay quiet).",
      }), ctx);
      assert.equal(validBuiltins.ok, true, JSON.stringify(validBuiltins));
      if (!validBuiltins.ok) return;
      assert.deepEqual(validBuiltins.claimSymbols, ["shouldRemind", "cacheMaxEntries"]);
    });
  });

  it("extractClaimSymbols ignores parenthetical prose and std methods while capturing real helper calls", () => {
    const files = new Map([
      ["src/date.ts", "function formatNumeric(n: number) { const sign = n < 0 ? '-' : ''; return sign + String(Math.abs(n)).padStart(4, '0'); }\n"],
    ]);
    const syms = extractClaimSymbols(
      "Padding separates sign (so -1 becomes -0001) using padStart and routes through formatNumeric().",
      files,
    );
    assert.deepEqual(syms, ["formatNumeric"]);
  });

  it("extractClaimSymbols ignores ALLCAPS prose acronyms and string/regex fragments like REDACTED, ANSI, private_key", () => {
    const files = new Map([
      ["src/env.ts", [
        "const SENSITIVE_KEY = /(?:secret|token|private_?key|api_?key)/i;",
        "export function isSensitiveEnvKey(key: string) { return SENSITIVE_KEY.test(key); }",
        "export function redactEnvironment(env: Record<string, string>) { return Object.fromEntries(Object.entries(env).map(([k, v]) => [k, isSensitiveEnvKey(k) ? '[REDACTED]' : v])); }",
        "// Strips ANSI CSI sequences and JSON BOM",
      ].join("\n")],
    ]);
    const syms = extractClaimSymbols(
      "Logging helpers must redact private_key values to REDACTED via redactEnvironment and isSensitiveEnvKey without leaking ANSI or JSON.",
      files,
    );
    assert.deepEqual(syms, ["redactEnvironment", "isSensitiveEnvKey"]);
  });

  it("extractWitnessTokens drops brittle local-variable std method chains while keeping exported contract symbols first", () => {
    const tokens = extractWitnessTokens("if (controlCharacters.test(url) || safeSchemes.has(s.trim())) return LocalCache.set(x);");
    assert.equal(tokens.includes("controlCharacters.test"), false);
    assert.equal(tokens.includes("safeSchemes.has"), false);
    assert.equal(tokens.includes("s.trim"), false);
    assert.equal(tokens.includes("LocalCache.set"), true);

    const ordered = extractWitnessTokens(
      "const tmp = localHelper(isSafeUrl(rawInput));",
      new Set(["isSafeUrl"]),
    );
    assert.equal(ordered[0], "isSafeUrl");
  });

  it("allows already-redacted placeholders like API_KEY: \"[REDACTED]\" in quotes while blocking real secrets", () => {
    withRepo((dir) => {
      writeFileSync(
        join(dir, "src", "env.test.ts"),
        "export const expected = {\n  API_KEY: \"[REDACTED]\",\n  SAFE: \"ok\",\n};\n",
        "utf8",
      );
      const ctx = { cwd: dir, records: [], now: NOW };
      const okRes = validateRuleProposal({
        claim: "Environment redaction keeps expected masks like API_KEY set to [REDACTED] in src/env.test.ts.",
        files: ["src/env.test.ts"],
        quotes: [{ path: "src/env.test.ts", text: "API_KEY: \"[REDACTED]\"," }],
      }, ctx);
      assert.equal(okRes.ok, true, JSON.stringify(okRes));

      const secretRes = validateRuleProposal({
        claim: "Environment redaction keeps expected masks like API_KEY set in src/env.test.ts.",
        files: ["src/env.test.ts"],
        quotes: [{ path: "src/env.test.ts", text: "API_KEY: \"sk-live-secret-token-value-123456\"," }],
      }, ctx);
      assert.equal(rejectCode(secretRes), "secret_in_quote");
    });
  });

  it("matches single-vs-double quoted JS imports/exports and reports 1-indexed quoteIndex on genuine mismatch", () => {
    withRepo((dir) => {
      writeFileSync(join(dir, "src", "index.ts"), "export { shouldRemind } from './cache.js';\n", "utf8");
      const ctx = { cwd: dir, records: [], now: NOW };
      const matched = validateRuleProposal({
        claim: "The public index re-exports shouldRemind from src/index.ts for downstream callers.",
        files: ["src/index.ts"],
        quotes: [{ path: "src/index.ts", text: "export { shouldRemind } from \"./cache.js\";" }],
      }, ctx);
      assert.equal(matched.ok, true, JSON.stringify(matched));

      const missed = validateRuleProposal({
        claim: "The public index re-exports shouldRemind from src/index.ts for downstream callers.",
        files: ["src/index.ts"],
        quotes: [
          { path: "src/index.ts", text: "export { shouldRemind } from './cache.js';" },
          { path: "src/index.ts", text: "export { nonexistentSymbol } from './cache.js';" },
        ],
      }, ctx);
      assert.equal(missed.ok, false);
      if (missed.ok) return;
      assert.equal(missed.code, "quote_not_found");
      assert.equal(missed.quoteIndex, 2);
    });
  });

  it("blocks credentials in matched source span even when caller uses mixed quote delimiters", () => {
    withRepo((dir) => {
      writeFileSync(join(dir, "src", "secrets.ts"), "export const API_KEY = \"correct-horse-battery-staple\";\n", "utf8");
      const ctx = { cwd: dir, records: [], now: NOW };
      const res = validateRuleProposal({
        claim: "Configuration exports API_KEY from src/secrets.ts for integration wiring.",
        files: ["src/secrets.ts"],
        quotes: [{ path: "src/secrets.ts", text: "export const API_KEY = 'correct-horse-battery-staple\";" }],
      }, ctx);
      assert.equal(rejectCode(res), "secret_in_quote");
    });
  });
});
