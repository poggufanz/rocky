import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, it, type TestContext } from "node:test";
import { formatSafeDeclineDetail } from "../commands/propose-rule.js";
import { computeFileAnchor, evaluateRationaleStanding } from "../core/anchor-status.js";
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
      // An uncited filename paired with an identifier not exported by any cited file still fails G4.
      const uncited = validateRuleProposal(proposal({
        claim: "Keep cache.test.ts covering helperCheck before processing user data.",
        files,
      }), ctx);
      assert.equal(rejectCode(uncited), "low_specificity");
      // Explicitly naming a valid exported symbol from a cited file passes G4 without repeating the basename or quote-local variable.
      const exportedFromCited = validateRuleProposal(proposal({
        claim: "shouldRemind keeps eviction checks quiet for small caches without rewriting the marker.",
      }), ctx);
      assert.equal(exportedFromCited.ok, true, JSON.stringify(exportedFromCited));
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

  it("G4: accepts an unquoted mention of a string-literal witness and marks unanchored exclusive claims with exclusiveWarning", () => {
    withRepo((dir) => {
      const quote = "if (mode === \"strict-mode\") return true;";
      writeFileSync(join(dir, "src", "mode.ts"), `export function isStrict(mode: string) {\n  ${quote}\n}\n`, "utf8");
      const result = validateRuleProposal(proposal({
        claim: "Checks run only when mode equals strict-mode so lenient parsing is skipped there.",
        files: ["src/mode.ts"],
        quotes: [{ path: "src/mode.ts", text: quote }],
      }), { cwd: dir, records: [], now: NOW });
      // Passes G4 and records at candidate tier with exclusiveWarning: true (no hard rejection).
      assert.equal(result.ok, true, JSON.stringify(result));
      if (result.ok) assert.equal(result.exclusiveWarning, true);
      const plain = validateRuleProposal(proposal({
        claim: "Checks run when mode equals strict-mode so lenient parsing is skipped there.",
        files: ["src/mode.ts"],
        quotes: [{ path: "src/mode.ts", text: quote }],
      }), { cwd: dir, records: [], now: NOW });
      assert.equal(plain.ok, true, JSON.stringify(plain));
      if (plain.ok) {
        assert.equal(plain.exclusiveWarning, undefined);
        assert.deepEqual(plain.citations[0]!.witnessTokens, ["strict-mode"]);
      }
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

  it("G7: an exclusive claim without a test-file quote records with exclusiveWarning while a test-file quote clears it", () => {
    withRepo((dir) => {
      const ctx = { cwd: dir, records: [], now: NOW };
      const candidateExclusive = validateRuleProposal(proposal({ claim: CLAIM }), ctx);
      assert.equal(candidateExclusive.ok, true, JSON.stringify(candidateExclusive));
      if (candidateExclusive.ok) {
        assert.equal(candidateExclusive.exclusiveWarning, true);
        assert.equal(candidateExclusive.citations.length, 1);
      }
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
      assert.equal(result.exclusiveWarning, undefined);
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

  it("extractWitnessTokens drops brittle local-variable std method chains while keeping specific bases and exported contract symbols first", () => {
    const tokens = extractWitnessTokens("if (controlCharacters.test(url) || safeSchemes.has(s.trim())) return LocalCache.set(x);");
    assert.equal(tokens.includes("controlCharacters.test"), false);
    assert.equal(tokens.includes("safeSchemes.has"), false);
    assert.equal(tokens.includes("s.trim"), false);
    assert.equal(tokens.includes("s"), false);
    assert.equal(tokens.includes("controlCharacters"), true);
    assert.equal(tokens.includes("safeSchemes"), true);
    assert.equal(tokens.includes("LocalCache.set"), true);

    assert.deepEqual(extractWitnessTokens("const ord = scopeOrdinals.get(k) ?? 0;"), ["scopeOrdinals"]);
    assert.deepEqual(extractWitnessTokens("const out = names.filter(Boolean);"), []);
    assert.deepEqual(extractWitnessTokens("const out = names.filter(Boolean);", new Set(["names"])), ["names"]);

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

  it("accepts single-word exported classes (len >= 3) and 3-char ALLCAPS constants while still rejecting keywords", () => {
    assert.deepEqual(extractWitnessTokens("export class Router { register() {} }", new Set(["Router"])), ["Router"]);
    assert.deepEqual(extractWitnessTokens("export const TTL = 300;"), ["TTL", "300"]);
    assert.deepEqual(extractWitnessTokens("const FOR = 1; const VAR = 2;"), []);

    withRepo((dir) => {
      const ctx = { cwd: dir, records: [], now: NOW };
      writeFileSync(join(dir, "src", "router.ts"), "export class Router {\n  private routes = [];\n}\n", "utf8");
      const classRes = validateRuleProposal({
        claim: "Router keeps route registration isolated per instance in src/router.ts.",
        files: ["src/router.ts"],
        quotes: [{ path: "src/router.ts", text: "export class Router {" }],
      }, ctx);
      assert.equal(classRes.ok, true, JSON.stringify(classRes));
      if (classRes.ok) assert.deepEqual(classRes.citations[0]!.witnessTokens, ["Router"]);

      writeFileSync(join(dir, "src", "ttl.ts"), "export const TTL = 60;\n", "utf8");
      const ttlRes = validateRuleProposal({
        claim: "Cache entries expire after TTL seconds so stale responses are dropped.",
        files: ["src/ttl.ts"],
        quotes: [{ path: "src/ttl.ts", text: "export const TTL = 60;" }],
      }, ctx);
      assert.equal(ttlRes.ok, true, JSON.stringify(ttlRes));
      if (ttlRes.ok) assert.ok(ttlRes.citations[0]!.witnessTokens.includes("TTL"));
    });
  });

  it("G5: skips duplicate check against the record targeted by supersedes while still rejecting other duplicates", () => {
    withRepo((dir) => {
      const existing = rationale(dir, { id: "rat-orig", anchors: [computeFileAnchor(dir, "src/cache.ts")!] });
      const refined = validateRuleProposal(proposal({ supersedes: "rat-orig" }), { cwd: dir, records: [existing], now: NOW });
      assert.equal(refined.ok, true, JSON.stringify(refined));
      if (refined.ok) assert.equal(refined.proposedSupersedes, "rat-orig");

      const otherDup = validateRuleProposal(proposal({ supersedes: "rat-different" }), { cwd: dir, records: [existing], now: NOW });
      assert.equal(rejectCode(otherDup), "duplicate");
      assert.equal(!otherDup.ok && otherDup.existingId, "rat-orig");
    });
  });

  it("G7: allows hyphenated compound modifiers like read-only and recognizes *_test.go / *_spec.rb / test_*.py", () => {
    withRepo((dir) => {
      const ctx = { cwd: dir, records: [], now: NOW };
      const readOnly = validateRuleProposal(proposal({
        claim: "The shouldRemind check treats cacheMaxEntries as read-only input across callers.",
      }), ctx);
      assert.equal(readOnly.ok, true, JSON.stringify(readOnly));

      writeFileSync(join(dir, "src", "cache_test.go"), "func TestShouldRemind(t *testing.T) { shouldRemind(21, 10) }\n", "utf8");
      const goTest = validateRuleProposal({
        claim: CLAIM,
        files: ["src/cache.ts", "src/cache_test.go"],
        quotes: [
          { path: "src/cache.ts", text: QUOTE },
          { path: "src/cache_test.go", text: "func TestShouldRemind(t *testing.T) { shouldRemind(21, 10) }" },
        ],
      }, ctx);
      assert.equal(goTest.ok, true, JSON.stringify(goTest));
    });
  });

  it("G3: retries locateQuote after stripping consistent line-number prefixes and hashes disk bytes", () => {
    withRepo((dir) => {
      const ctx = { cwd: dir, records: [], now: NOW };
      for (const prefixQuote of [
        `5: ${QUOTE}`,
        `  5 | ${QUOTE}`,
        `5\t${QUOTE}`,
        `4: export function shouldRemind(size: number, cacheMaxEntries: number): boolean {\n5:   ${QUOTE}`,
      ]) {
        const res = validateRuleProposal(proposal({
          quotes: [{ path: "src/cache.ts", text: prefixQuote }],
        }), ctx);
        assert.equal(res.ok, true, prefixQuote);
        if (!res.ok) continue;
        if (!prefixQuote.includes("\n")) {
          assert.equal(res.citations[0]!.lineStart, 5);
          assert.equal(res.citations[0]!.snippetHash, explainContentHash(QUOTE));
        } else {
          assert.equal(res.citations[0]!.lineStart, 4);
          assert.equal(res.citations[0]!.lineEnd, 5);
        }
      }

      // Inconsistent prefixes across lines do not match.
      const mixed = validateRuleProposal(proposal({
        quotes: [{
          path: "src/cache.ts",
          text: `4: export function shouldRemind(size: number, cacheMaxEntries: number): boolean {\n5 | ${QUOTE}`,
        }],
      }), ctx);
      assert.equal(rejectCode(mixed), "quote_not_found");
    });
  });

  it("G2: enforces quote byte bounds against whitespace-collapsed trimmed text rather than raw indentation", () => {
    withRepo((dir) => {
      const indentedLine = `${" ".repeat(180)}${QUOTE}`;
      writeFileSync(join(dir, "src", "indented.ts"), `export function shouldRemind(size: number, cacheMaxEntries: number) {\n${indentedLine}\n}\n`, "utf8");
      assert.ok(Buffer.byteLength(indentedLine, "utf8") > 200);
      const res = validateRuleProposal({
        claim: PLAIN_CLAIM,
        files: ["src/indented.ts"],
        quotes: [{ path: "src/indented.ts", text: indentedLine }],
      }, { cwd: dir, records: [], now: NOW });
      assert.equal(res.ok, true, JSON.stringify(res));

      // Whitespace-padded short quote still fails with collapsed byte count.
      const paddedShort = validateRuleProposal(proposal({
        quotes: [{ path: "src/cache.ts", text: "          size > 2          " }],
      }), { cwd: dir, records: [], now: NOW });
      assert.equal(paddedShort.ok, false);
      if (!paddedShort.ok) {
        assert.equal(paddedShort.code, "invalid_quotes");
        assert.equal(paddedShort.quoteIndex, 1);
        assert.equal(paddedShort.quoteBytes, 8);
      }
    });
  });

  it("G4: recognizes standard Web and Node runtime globals like AbortSignal without rejecting as unknown symbols", () => {
    withRepo((dir) => {
      const ctx = { cwd: dir, records: [], now: NOW };
      const res = validateRuleProposal(proposal({
        claim: "The shouldRemind helper respects `AbortSignal`, `TextEncoder`, `URLSearchParams`, and fetch() alongside cacheMaxEntries.",
      }), ctx);
      assert.equal(res.ok, true, JSON.stringify(res));
    });
  });

  it("attaches typed diagnostic fields on gate rejections", () => {
    withRepo((dir) => {
      const ctx = { cwd: dir, records: [], now: NOW };
      const shortClaim = validateRuleProposal(proposal({ claim: "Uses cacheMaxEntries." }), ctx);
      assert.equal(shortClaim.ok, false);
      if (!shortClaim.ok) {
        assert.equal(shortClaim.code, "invalid_claim_bounds");
        assert.equal(shortClaim.claimBytes, 21);
      }

      const unknownSym = validateRuleProposal(proposal({
        claim: "The reminder calls fakeHelper() past 2 * cacheMaxEntries so small caches stay quiet.",
      }), ctx);
      assert.equal(unknownSym.ok, false);
      if (!unknownSym.ok) {
        assert.equal(unknownSym.code, "unknown_claim_symbol");
        assert.equal(unknownSym.unknownSymbol, "fakeHelper()");
      }

      const exclusive = validateRuleProposal(proposal({ claim: CLAIM }), ctx);
      assert.equal(exclusive.ok, true);
      if (exclusive.ok) {
        assert.equal(exclusive.exclusiveWarning, true);
      }

      const slopClaim = validateRuleProposal(proposal({ claim: "Always validate user input carefully before processing data" }), ctx);
      assert.equal(slopClaim.ok, false);
      if (!slopClaim.ok) {
        assert.equal(slopClaim.code, "low_specificity");
        assert.equal(slopClaim.specificityTarget, "claim");
        assert.ok(Array.isArray(slopClaim.suggestedSymbols) && slopClaim.suggestedSymbols.includes("shouldRemind"));
      }

      // Secret-like exported symbol names must never be suggested in low_specificity hints.
      writeFileSync(
        join(dir, "src", "auth.ts"),
        "export const apiKeyHeader = 'x-key';\nexport function verifySession(maxRetries: number) { return maxRetries > 0; }\n",
        "utf8",
      );
      const authSlop = validateRuleProposal(proposal({
        claim: "Always validate user input carefully before processing auth requests.",
        files: ["src/auth.ts"],
        quotes: [{ path: "src/auth.ts", text: "export function verifySession(maxRetries: number) { return maxRetries > 0; }" }],
      }), ctx);
      assert.equal(authSlop.ok, false);
      if (!authSlop.ok) {
        assert.equal(authSlop.code, "low_specificity");
        assert.equal(authSlop.suggestedSymbols?.some((s) => /apiKey/iu.test(s)), false);
        assert.ok(authSlop.suggestedSymbols?.includes("verifySession"));
      }

      writeFileSync(join(dir, "src", "plain.ts"), "  return value + other;\n", "utf8");
      const lowQuote = validateRuleProposal(proposal({
        claim: "The plain.ts helper adds value and other together for cacheMaxEntries math.",
        files: ["src/plain.ts"],
        quotes: [{ path: "src/plain.ts", text: "return value + other;" }],
      }), ctx);
      assert.equal(lowQuote.ok, false);
      if (!lowQuote.ok) {
        assert.equal(lowQuote.code, "low_specificity");
        assert.equal(lowQuote.specificityTarget, "quote");
        assert.equal(lowQuote.quoteIndex, 1);
      }

      // fileIndex on missing file (2nd entry), file_too_large, unsafe_path, and quoteIndex/quoteIssue on invalid_quotes & secret_in_quote.
      const missingSecond = validateRuleProposal(proposal({
        files: ["src/cache.ts", "src/does-not-exist.ts"],
      }), ctx);
      assert.equal(missingSecond.ok, false);
      if (!missingSecond.ok) {
        assert.equal(missingSecond.code, "invalid_files");
        assert.equal(missingSecond.fileIndex, 2);
      }

      const pathNotInFiles = validateRuleProposal(proposal({
        quotes: [
          { path: "src/cache.ts", text: QUOTE },
          { path: "src/other.ts", text: QUOTE },
        ],
      }), ctx);
      assert.equal(pathNotInFiles.ok, false);
      if (!pathNotInFiles.ok) {
        assert.equal(pathNotInFiles.code, "invalid_quotes");
        assert.equal(pathNotInFiles.quoteIndex, 2);
        assert.equal(pathNotInFiles.quoteIssue, "path_not_in_files");
      }

      const secretSecond = validateRuleProposal(proposal({
        quotes: [
          { path: "src/cache.ts", text: QUOTE },
          { path: "src/cache.ts", text: `const k = "AKIA${"ABCDEFGHIJKLMNOP"}";` },
        ],
      }), ctx);
      assert.equal(secretSecond.ok, false);
      if (!secretSecond.ok) {
        assert.equal(secretSecond.code, "secret_in_quote");
        assert.equal(secretSecond.quoteIndex, 2);
      }

      writeFileSync(join(dir, "src", "huge.ts"), "x".repeat(1024 * 1024 + 16), "utf8");
      const tooLarge = validateRuleProposal(proposal({
        files: ["src/cache.ts", "src/huge.ts"],
      }), ctx);
      assert.equal(tooLarge.ok, false);
      if (!tooLarge.ok) {
        assert.equal(tooLarge.code, "file_too_large");
        assert.equal(tooLarge.fileIndex, 2);
      }

      const outsideDir = mkdtempSync(join(tmpdir(), "rocky-outside-"));
      try {
        writeFileSync(join(outsideDir, "escape.ts"), "export const ESC = 1;\n", "utf8");
        symlinkSync(join(outsideDir, "escape.ts"), join(dir, "src", "link.ts"));
        const unsafeSecond = validateRuleProposal(proposal({
          files: ["src/cache.ts", "src/link.ts"],
        }), ctx);
        assert.equal(unsafeSecond.ok, false);
        if (!unsafeSecond.ok) {
          assert.equal(unsafeSecond.code, "unsafe_path");
          assert.equal(unsafeSecond.fileIndex, 2);
        }
      } finally {
        rmSync(outsideDir, { recursive: true, force: true });
      }
    });
  });

  it("G4: allows forbidden APIs in prohibition clauses while rejecting unknown calls in positive clauses", () => {
    withRepo((dir) => {
      const ctx = { cwd: dir, records: [], now: NOW };
      const testQuote = { path: "src/test/cache.test.ts", text: TEST_SRC.trim() };

      // Prohibition clause naming absent forbidden API passes when test-anchored.
      const prohibited = validateRuleProposal({
        claim: "Never call execSync() when checking cacheMaxEntries in shouldRemind.",
        files: ["src/cache.ts", "src/test/cache.test.ts"],
        quotes: [{ path: "src/cache.ts", text: QUOTE }, testQuote],
      }, ctx);
      assert.equal(prohibited.ok, true, JSON.stringify(prohibited));

      // Non-exclusive prohibition cue ("avoid") without exclusive quantifier passes even without test quote.
      const avoidCall = validateRuleProposal(proposal({
        claim: "Callers avoid child_process.execSync() when checking cacheMaxEntries in shouldRemind.",
      }), ctx);
      assert.equal(avoidCall.ok, true, JSON.stringify(avoidCall));

      // Prohibition in first clause must NOT suppress unknown call in a following positive clause.
      const nextClause = validateRuleProposal({
        claim: "Never call execSync(); callers invoke fakeHelper() for cacheMaxEntries.",
        files: ["src/cache.ts", "src/test/cache.test.ts"],
        quotes: [{ path: "src/cache.ts", text: QUOTE }, testQuote],
      }, ctx);
      assert.equal(nextClause.ok, false);
      if (!nextClause.ok) {
        assert.equal(nextClause.code, "unknown_claim_symbol");
        assert.equal(nextClause.unknownSymbol, "fakeHelper()");
      }

      const contrastClause = validateRuleProposal({
        claim: "Avoid execSync() but call fakeHelper() when checking cacheMaxEntries.",
        files: ["src/cache.ts", "src/test/cache.test.ts"],
        quotes: [{ path: "src/cache.ts", text: QUOTE }, testQuote],
      }, ctx);
      assert.equal(contrastClause.ok, false);
      if (!contrastClause.ok) {
        assert.equal(contrastClause.code, "unknown_claim_symbol");
        assert.equal(contrastClause.unknownSymbol, "fakeHelper()");
      }
    });
  });

  it("G4: allows dotted STD_METHODS on generic lowercase variables while rejecting compound receivers and unknown methods", () => {
    withRepo((dir) => {
      const ctx = { cwd: dir, records: [], now: NOW };
      const allowed = validateRuleProposal(proposal({
        claim: "Callers normalize input with str.trim() and check map.get() before cacheMaxEntries comparison.",
      }), ctx);
      assert.equal(allowed.ok, true, JSON.stringify(allowed));

      const unknownCompound = validateRuleProposal(proposal({
        claim: "Callers check fakeCache.get() before comparing size against cacheMaxEntries.",
      }), ctx);
      assert.equal(unknownCompound.ok, false);
      if (!unknownCompound.ok) {
        assert.equal(unknownCompound.code, "unknown_claim_symbol");
        assert.equal(unknownCompound.unknownSymbol, "fakeCache.get()");
      }

      const unknownPascal = validateRuleProposal(proposal({
        claim: "Callers check Store.get() before comparing size against cacheMaxEntries.",
      }), ctx);
      assert.equal(unknownPascal.ok, false);
      if (!unknownPascal.ok) {
        assert.equal(unknownPascal.code, "unknown_claim_symbol");
        assert.equal(unknownPascal.unknownSymbol, "Store.get()");
      }

      const unknownMethod = validateRuleProposal(proposal({
        claim: "Callers invoke str.nonexistentMethod() before comparing against cacheMaxEntries.",
      }), ctx);
      assert.equal(unknownMethod.ok, false);
      if (!unknownMethod.ok) {
        assert.equal(unknownMethod.code, "unknown_claim_symbol");
        assert.equal(unknownMethod.unknownSymbol, "str.nonexistentMethod()");
      }
    });
  });

  it("G4: recognizes non-ESM single-word exports in Python, Rust, Go, CommonJS, and Java/C#", () => {
    withRepo((dir) => {
      const ctx = { cwd: dir, records: [], now: NOW };
      const cases: Array<{ file: string; content: string; quote: string; claim: string }> = [
        {
          file: "src/parser.py",
          content: "def parse(raw):\n    return raw.strip()\n",
          quote: "def parse(raw): return raw.strip()",
          claim: "The parse function strips surrounding whitespace before returning the token.",
        },
        {
          file: "src/router.rs",
          content: "pub fn route(req: &str) -> bool {\n    !req.is_empty()\n}\n",
          quote: "pub fn route(req: &str) -> bool {",
          claim: "The route function returns false for empty request paths in this module.",
        },
        {
          file: "src/router.go",
          content: "package net\nfunc Route(raw string) bool {\n\treturn len(raw) > 0\n}\n",
          quote: "func Route(raw string) bool {",
          claim: "The Route function requires a non-empty raw path before dispatching.",
        },
        {
          file: "src/legacy.cjs",
          content: "function parse(x) { return x; }\nmodule.exports = { parse };\n",
          quote: "function parse(x) { return x; }",
          claim: "The parse helper returns the input value unchanged for legacy callers.",
        },
        {
          file: "src/Router.java",
          content: "public final class Router {\n  int count;\n}\n",
          quote: "public final class Router {",
          claim: "The Router class stays final so callers do not subclass routing state.",
        },
      ];
      for (const tc of cases) {
        writeFileSync(join(dir, tc.file), tc.content, "utf8");
        const res = validateRuleProposal({
          claim: tc.claim,
          files: [tc.file],
          quotes: [{ path: tc.file, text: tc.quote }],
        }, ctx);
        assert.equal(res.ok, true, `${tc.file}: ${JSON.stringify(res)}`);
      }
    });
  });

  it("G5: keeps proposals citing lines past 128 KiB on a 200 KiB file fresh, visible, and deduplicated", () => {
    withRepo((dir) => {
      const filler = "// padding line to push the cited function past 128 KiB\n".repeat(Math.ceil((200 * 1024) / 56));
      const content = `${filler}${CACHE_SRC}`;
      assert.ok(Buffer.byteLength(content, "utf8") > 200 * 1024);
      writeFileSync(join(dir, "src", "large.ts"), content, "utf8");

      const largeProposal = proposal({
        files: ["src/large.ts"],
        quotes: [{ path: "src/large.ts", text: QUOTE }],
      });
      const first = validateRuleProposal(largeProposal, { cwd: dir, records: [], now: NOW });
      assert.equal(first.ok, true, JSON.stringify(first));
      if (!first.ok) return;

      const stored = rationale(dir, {
        id: "rat-large",
        excerpt: first.excerpt,
        files: first.files,
        anchors: first.anchors,
        citations: first.citations,
        claimSymbols: first.claimSymbols,
      });
      const standing = evaluateRationaleStanding(stored, new Map(), dir, new Map());
      assert.equal(standing.status, "fresh");
      assert.equal(standing.hidden, false);

      const second = validateRuleProposal(largeProposal, { cwd: dir, records: [stored], now: NOW });
      assert.equal(rejectCode(second), "duplicate");
      assert.equal(!second.ok && second.existingId, "rat-large");
    });
  });

  it("G3: a quote that drops or invents a `*` is refused, in code and in comments", () => {
    withRepo((dir) => {
      const lines = [
        "export const Note = () => <p>Don't retry</p>;",
        "const GLOB = 'src/*';",
        "export const orderTotal = unitPrice",
        "  * retryCount;",
        "/**",
        " * Every stage must source ENVELOPE_VERSION",
        " * and TAG_PREFIX from the contract file.",
        " * It reads baseCount chargeCard in order.",
        " */",
        "export const ENVELOPE_VERSION = 1;",
      ];
      writeFileSync(join(dir, "src", "contract.ts"), lines.join("\n"), "utf8");
      const code = (text: string): string | undefined => rejectCode(validateRuleProposal({
        claim: "Stages must source ENVELOPE_VERSION and orderTotal from src/contract.ts.",
        files: ["src/contract.ts"], quotes: [{ path: "src/contract.ts", text }],
      }, { cwd: dir, records: [], now: NOW }));
      assert.equal(code("export const orderTotal = unitPrice retryCount;"), "quote_not_found");
      assert.equal(code("It reads baseCount\n * chargeCard in order."), "quote_not_found");
      assert.equal(code("must source ENVELOPE_VERSION and TAG_PREFIX from the contract file."), "quote_not_found");
      assert.equal(code("must source ENVELOPE_VERSION\n * and TAG_PREFIX from the contract file."), undefined);
    });
  });

  it("G4: a common word does not become specific because a cited file exports it", () => {
    withRepo((dir) => {
      const text = "export function run(orderCount: number) { return orderCount > 3; }";
      writeFileSync(join(dir, "src", "run.ts"), text, "utf8");
      const code = (claim: string): string | undefined => rejectCode(validateRuleProposal({
        claim, files: ["src/run.ts"], quotes: [{ path: "src/run.ts", text: "return orderCount > 3;" }],
      }, { cwd: dir, records: [], now: NOW }));
      assert.equal(code("Always run the tests and get a review before you merge any data change."), "low_specificity");
      assert.equal(code("Call run() before a merge so that large batches are always checked first."), undefined);
      assert.equal(code("Call `run` before a merge so that large batches are always checked first."), undefined);
    });
  });

  it("G4: generic advice stays refused when the quote declares the exported word itself", () => {
    withRepo((dir) => {
      const declaration = "export function run(orderCount: number) {";
      const files: Record<string, string> = {
        "src/run.ts": `${declaration}\n  return orderCount > 3;\n}\n`,
        "src/route.ts": "export async function POST(req: Request) {\n  return saveOrder(await req.json());\n}\n",
        "src/names.ts": "export const names = [\"a\"];\nexport const short = names.filter((n) => n.length < 3);\n",
      };
      for (const [path, content] of Object.entries(files)) writeFileSync(join(dir, path), content, "utf8");
      const code = (claim: string, path: string, text: string): string | undefined => rejectCode(validateRuleProposal(
        { claim, files: [path], quotes: [{ path, text }] }, { cwd: dir, records: [], now: NOW },
      ));
      for (const claim of [
        "Always run the tests and get a review before you merge any data change.",
        "Always run the tests in run.ts and get a review before you merge a change.",
        "Check the test run(s) and get a review before you merge any data change.",
      ]) assert.equal(code(claim, "src/run.ts", declaration), "low_specificity", claim);
      assert.equal(
        code("Please validate the body of each POST request before you save any data.", "src/route.ts", "return saveOrder(await req.json());"),
        "low_specificity",
      );
      assert.equal(
        code("Pick good names for things so that other people can read the code later.", "src/names.ts", "names.filter((n) => n.length < 3)"),
        "low_specificity",
      );
      assert.equal(code("Call run() before a merge so that large batches are checked first.", "src/run.ts", declaration), undefined);
      assert.equal(code("Call `run` before a merge so that large batches are checked first.", "src/run.ts", declaration), undefined);
      assert.equal(code("The `POST` handler saves the order without checking the request body.", "src/route.ts", "return saveOrder(await req.json());"), undefined);
    });
  });

  it("G4: a hint shows a plain exported word in the form the gate accepts", () => {
    withRepo((dir) => {
      writeFileSync(join(dir, "src", "run.ts"), "export function run(orderCount: number) {\n  return orderCount > 3;\n}\n", "utf8");
      const result = validateRuleProposal({
        claim: "Get a review from another person before you merge any data change.",
        files: ["src/run.ts"], quotes: [{ path: "src/run.ts", text: "export function run(orderCount: number) {" }],
      }, { cwd: dir, records: [], now: NOW });
      assert.equal(result.ok, false);
      if (!result.ok) {
        assert.ok(result.suggestedSymbols?.includes("`run`"), JSON.stringify(result.suggestedSymbols));
        assert.ok(result.suggestedSymbols?.includes("orderCount"));
        assert.match(formatSafeDeclineDetail(result), /`run`/u);
      }
    });
  });

  it("G4: every hint is accepted when the claim follows it", () => {
    withRepo((dir) => {
      const cases = [
        ["src/config.ts", "config.retries = attempts.count;", "export const orderTotal = 1;\nconfig.retries = attempts.count;\n"],
        ["src/icon.ts", "load('assets/icons/wolf.svg');", "export function icon() {\n  load('assets/icons/wolf.svg');\n}\n"],
        ["src/run.ts", "export function run(orderCount: number) {", "export function run(orderCount: number) {\n  return 1;\n}\n"],
      ] as const;
      let followed = 0;
      for (const [path, text, content] of cases) {
        writeFileSync(join(dir, path), content, "utf8");
        const check = (claim: string) => validateRuleProposal({ claim, files: [path], quotes: [{ path, text }] }, { cwd: dir, records: [], now: NOW });
        const vague = check("Get a review from another person before you merge any data change.");
        assert.equal(vague.ok, false);
        for (const hint of vague.ok ? [] : vague.suggestedSymbols ?? []) {
          followed += 1;
          const again = check(`Keep ${hint} the way it is, because the other callers depend on it.`);
          assert.equal(again.ok, true, `${hint}: ${JSON.stringify(again)}`);
        }
      }
      assert.ok(followed >= 3);
    });
  });

  it("G4: a kind before or after a plain exported word marks it as code", () => {
    withRepo((dir) => {
      const text = "export function normalize(raw: string) {";
      writeFileSync(join(dir, "src", "text.ts"), `${text}\n  return raw;\n}\n`, "utf8");
      const code = (claim: string): string | undefined => rejectCode(validateRuleProposal(
        { claim, files: ["src/text.ts"], quotes: [{ path: "src/text.ts", text }] }, { cwd: dir, records: [], now: NOW },
      ));
      assert.equal(code("The function normalize strips spaces before the value is stored."), undefined);
      assert.equal(code("The normalize function strips spaces before the value is stored."), undefined);
      assert.equal(code("Please normalize all the data carefully before you store any value."), "low_specificity");
      writeFileSync(join(dir, "src", "words.ts"), "export const name = 1;\nexport const call = 2;\nexport const value = 3;\n", "utf8");
      const words = (claim: string): string | undefined => rejectCode(validateRuleProposal(
        { claim, files: ["src/words.ts"], quotes: [{ path: "src/words.ts", text: "export const name = 1;" }] }, { cwd: dir, records: [], now: NOW },
      ));
      assert.equal(words("Give every function name a clear meaning before you ask for a review."), "low_specificity");
      assert.equal(words("Check the result of each function call before you store anything."), "low_specificity");
      assert.equal(words("Keep `name` stable, because the other callers depend on this one."), undefined);
    });
  });

  it("G4: prioritizes rule quote witnessTokens in low_specificity hints and flags plain line-comment quotes", () => {
    withRepo((dir) => {
      const serializerSrc = [
        "export function canonicalJson(v: unknown) { return JSON.stringify(v); }",
        "export function redactAttributes(v: unknown) { return v; }",
        "export function computeFrameDigest(v: string) { return v; }",
        "export function serializeAuditFrame(frameDigest: string) {",
        "  // keep this check simple and clear across calls",
        "  const ord = scopeOrdinals.get(frameDigest) ?? 0;",
        "  return `${frameDigest}:${ord}`;",
        "}",
        "",
      ].join("\n");
      writeFileSync(join(dir, "src", "serializer.ts"), serializerSrc, "utf8");
      const ctx = { cwd: dir, records: [], now: NOW };

      // 1) Quote using local std method chain `scopeOrdinals.get(frameDigest)` now extracts `scopeOrdinals` and `frameDigest`!
      const chainOk = validateRuleProposal({
        claim: "serializeAuditFrame tracks per-frame offsets using scopeOrdinals and frameDigest.",
        files: ["src/serializer.ts"],
        quotes: [{ path: "src/serializer.ts", text: "const ord = scopeOrdinals.get(frameDigest) ?? 0;" }],
      }, ctx);
      assert.equal(chainOk.ok, true, JSON.stringify(chainOk));
      if (chainOk.ok) {
        assert.deepEqual(chainOk.citations[0]!.witnessTokens, ["scopeOrdinals", "frameDigest"]);
      }

      // 2) Claim low_specificity hints put quote's own witnessTokens BEFORE earlier file exports.
      const claimLow = validateRuleProposal({
        claim: "Always validate audit payloads carefully before returning output.",
        files: ["src/serializer.ts"],
        quotes: [{ path: "src/serializer.ts", text: "const ord = scopeOrdinals.get(frameDigest) ?? 0;" }],
      }, ctx);
      assert.equal(claimLow.ok, false);
      if (!claimLow.ok) {
        assert.equal(claimLow.code, "low_specificity");
        assert.equal(claimLow.specificityTarget, "claim");
        assert.deepEqual(claimLow.suggestedSymbols, ["scopeOrdinals", "frameDigest", "canonicalJson"]);
      }

      // 3) Plain line comment quote with no specific identifiers sets quoteCommentOnly: true.
      const commentQuote = validateRuleProposal({
        claim: "serializeAuditFrame keeps frameDigest checks consistent across callers.",
        files: ["src/serializer.ts"],
        quotes: [{ path: "src/serializer.ts", text: "// keep this check simple and clear across calls" }],
      }, ctx);
      assert.equal(commentQuote.ok, false);
      if (!commentQuote.ok) {
        assert.equal(commentQuote.code, "low_specificity");
        assert.equal(commentQuote.specificityTarget, "quote");
        assert.equal(commentQuote.quoteCommentOnly, true);
      }
    });
  });
});
