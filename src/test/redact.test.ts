import { strict as assert } from "node:assert";
import { test } from "node:test";
import { execFileSync } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { showCommitLine } from "../core/git-diff.js";
import {
  hasSecretRedaction,
  PRIVATE_REDACTION_MARKER,
  redactSecrets,
  redactSecretsAtBoundary,
  sanitizeMultilineBlock,
  stripInvisibleControls,
  stripPrivateTags,
} from "../core/redact.js";
import {
  AMBIGUOUS_CONTINUATION_MARKER,
  SYNTHETIC_DELIMITER_PRESERVATION_VECTORS,
  SYNTHETIC_EOF_AMBIGUITY_VECTORS,
  SYNTHETIC_EVERY_CONTROL_SPLIT_VECTORS,
  SYNTHETIC_MULTI_CONTROL_PROBES,
  SYNTHETIC_NON_EOF_CONTROL_PROBES,
  SYNTHETIC_SECRET_CLOSURE_VECTORS,
  SYNTHETIC_TEACH_PROVENANCE_VECTORS,
} from "./secret-vectors.js";

test("redactSecrets masks known secret shapes and keeps surrounding text", () => {
  const input = "deploy with sk-ant-abcdefghijklmnopqrst123 done";
  const out = redactSecrets(input);
  assert.ok(!out.includes("sk-ant-abcdefghijklmnopqrst123"));
  assert.ok(out.includes("deploy with"));
  assert.ok(out.includes("[redacted anthropic key]"));
});

test("redactSecrets leaves clean text untouched", () => {
  assert.equal(redactSecrets("margin-top: 8px"), "margin-top: 8px");
});

test("redactSecrets handles multiple hits in one string", () => {
  const out = redactSecrets("a AKIAABCDEFGHIJKLMNOP b npm_" + "x".repeat(36) + " c");
  assert.ok(out.includes("[redacted aws access key]"));
  assert.ok(out.includes("[redacted npm token]"));
});

test("redactSecrets keeps both GitHub token alternatives boundary-aware", () => {
  const ghp = "ghp_abcdefghijklmnopqrstuvwxyz1234567890";
  const githubPat = "github_pat_abcdefghijklmnopqrstuvwxyz123456";
  assert.equal(redactSecrets(`x${ghp}`), `x${ghp}`);
  assert.equal(redactSecrets(`x${githubPat}`), `x${githubPat}`);
  assert.match(redactSecrets(`${ghp}x`), /\[redacted github token\]/u);
  assert.match(redactSecrets(`${githubPat}x`), /\[redacted github token\]/u);
});

test("redactSecrets masks password assignments", () => {
  assert.equal(
    redactSecrets('credentials: password = "pA7!cV2@kL9"'),
    "credentials: [redacted password assignment]",
  );
});

test("redactSecrets masks quoted and unquoted credential assignments without leaving value tails", () => {
  const cases = [
    "password=pA7!cV2@kL9",
    "secret='rT8$wX3!nM6'",
    "token=tok_aB3d-E5fG7hI9jK2mN4pQ6",
    'api_key="api-aB3dE5fG7hI9jK2mN4pQ6"',
    "authorization: Bearer syn_aB3dE5fG7hI9jK2mN4pQ6",
  ];

  for (const input of cases) {
    assert.match(redactSecrets(input), /^\[redacted (?:password|credential) assignment\]$/u, input);
  }
});

test("shared secret vectors redact quoted keys, exact-looking values, controls, and overlap cleanly", () => {
  for (const vector of SYNTHETIC_SECRET_CLOSURE_VECTORS) {
    assert.equal(redactSecretsAtBoundary(vector.text), vector.replacement, vector.name);
  }
});

test("logical controls bind ambiguous canonical continuations and preserve only outside text", () => {
  for (const vector of SYNTHETIC_DELIMITER_PRESERVATION_VECTORS) {
    assert.equal(redactSecretsAtBoundary(vector.text), vector.durable, vector.name);
  }
});

test("ambiguity disclosure marker has stable spelling", () => {
  assert.equal(AMBIGUOUS_CONTINUATION_MARKER, "[redacted ambiguous continuation]");
});

test("every control split and suffix context maps the complete canonical span", () => {
  for (const vector of SYNTHETIC_EVERY_CONTROL_SPLIT_VECTORS) {
    const output = redactSecretsAtBoundary(vector.text);
    assert.equal(output, vector.durable, vector.name);
    assert.ok(output.includes(vector.control), vector.name);
    if (vector.reconstructableSuffix !== undefined) {
      assert.ok(!output.includes(vector.reconstructableSuffix), vector.name);
    }
    if (vector.outsideText) assert.ok(output.endsWith(vector.outsideText), vector.name);
  }
});

test("non-EOF review probes redact full unquoted and quoted values", () => {
  for (const vector of SYNTHETIC_NON_EOF_CONTROL_PROBES) {
    const output = redactSecretsAtBoundary(vector.text);
    assert.equal(output, vector.durable, vector.name);
    assert.ok(!output.includes(vector.leakedSuffix), vector.name);
  }
});

test("multiple logical controls preserve every delimiter under structural marker policy", () => {
  for (const vector of SYNTHETIC_MULTI_CONTROL_PROBES) {
    assert.equal(redactSecretsAtBoundary(vector.text), vector.durable, vector.name);
  }
});

test("ambiguous EOF continuations use a stable conservative-redaction marker", () => {
  for (const vector of SYNTHETIC_EOF_AMBIGUITY_VECTORS) {
    assert.equal(redactSecretsAtBoundary(vector.text), vector.durable, vector.name);
  }
});

test("redactSecrets masks repeated matches of one secret kind", () => {
  const secret = "AKIAABCDEFGHIJKLMNOP";
  assert.equal(
    redactSecrets(`${secret} then ${secret}`),
    "[redacted aws access key] then [redacted aws access key]",
  );
});

test("redactSecretsAtBoundary matches a token after an invisible control follows visible text", () => {
  const token = "sk-ant-abcdefghijklmnopqrst123";
  const normalized = stripInvisibleControls(`prefix\u061C${token}`);
  assert.equal(normalized, `prefix${token}`);
  assert.equal(redactSecretsAtBoundary(`prefix\u061C${token}`), "prefix[redacted anthropic key]");
  assert.equal(
    redactSecretsAtBoundary(`prefix\u061Csk-\u061Cant-abcdefghijklmnopqrst123`),
    "prefix[redacted anthropic key]",
  );
});

test("redactSecretsAtBoundary preserves trailing boundaries removed after fixed-length tokens", () => {
  const aws = "AKIAABCDEFGHIJKLMNOP";
  const npm = "npm_abcdefghijklmnopqrstuvwxyz1234567890";
  assert.equal(redactSecretsAtBoundary(`${aws}\u061Csuffix`), "[redacted aws access key]suffix");
  assert.equal(redactSecretsAtBoundary(`${npm}\u061Csuffix`), "[redacted npm token]suffix");
});

test("redactSecretsAtBoundary redacts the whole variable-length match after a removed boundary", () => {
  const cases: ReadonlyArray<readonly [string, string]> = [
    ["sk-ant-abcdefghijklmnopqrst", "anthropic key"],
    ["ghp_abcdefghijklmnopqrstuvwxyz1234567890", "github token"],
    ["xoxb-1234567890abcdefghijklmnop", "slack token"],
    ["sk-abcdefghijklmnopqrst", "openai key"],
  ];

  for (const [token, kind] of cases) {
    assert.equal(
      redactSecretsAtBoundary(`😀${token}\u061Cuvw`),
      `😀[redacted ${kind}]`,
      kind,
    );
  }
});

test("redactSecretsAtBoundary keeps an internal split inside a longer token", () => {
  const token = `sk-ant-${"abcdefghijklmnopqrst"}\u061Cuvw`;
  assert.equal(
    redactSecretsAtBoundary(`😀${token}!`),
    "😀[redacted anthropic key]!",
  );
});

test("redactSecretsAtBoundary removes recognizable fragments for every secret family", () => {
  const cases: ReadonlyArray<readonly [string, string]> = [
    ["AKIAABCDEFGH", "aws access key"],
    ["-----BEGIN RSA PR", "private key"],
    ["ghp_abcdefgh", "github token"],
    ["github_pat_abcdefgh", "github token"],
    ["xoxb-abcdefgh", "slack token"],
    ["sk-ant-abcdefgh", "anthropic key"],
    ["sk-abcdefgh", "openai key"],
    ["npm_abcdefgh", "npm token"],
    ["password = \"secret", "password assignment"],
  ];

  for (const [fragment, kind] of cases) {
    const output = redactSecretsAtBoundary(`prefix\u061C${fragment}`, { mayBeTruncated: true });
    assert.doesNotMatch(output, new RegExp(fragment.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), "u"), `${kind}: ${fragment}`);
    assert.equal(output, "prefix", kind);
  }
});

test("redactSecretsAtBoundary scrubs truncated fragments only at bounded input EOF", () => {
  const fragment = "sk-ant-abc";
  assert.equal(
    redactSecretsAtBoundary(`prefix\u061C${fragment}`, { mayBeTruncated: true }),
    "prefix",
  );
  assert.equal(
    redactSecretsAtBoundary(`prefix\u061C${fragment} tail`, { mayBeTruncated: true }),
    `prefix${fragment} tail`,
  );
});

test("redactSecretsAtBoundary does not treat internal controls as token boundaries", () => {
  const input = "task-\u061Cant-abcdefghijklmnopqrst123";
  assert.equal(redactSecretsAtBoundary(input, { mayBeTruncated: true }), "task-ant-abcdefghijklmnopqrst123");
  const embedded = "prefix\u061CAKIAABCDEFGHIJKLMNOPsuffix";
  assert.equal(redactSecretsAtBoundary(embedded), "prefixAKIAABCDEFGHIJKLMNOPsuffix");
});

test("redactSecretsAtBoundary preserves embedded family-like prose", () => {
  const safe = [
    "task-ant-abcdefghijklmnopqrst123",
    "mask-value",
    "flask-app",
    "npm_install",
    "github_pattern",
    "passwordless",
  ];
  for (const value of safe) {
    assert.equal(redactSecretsAtBoundary(value), value, value);
    assert.equal(redactSecretsAtBoundary(value, { mayBeTruncated: true }), value, value);
  }
});

test("teach provenance subjects and comments redact 20 synthetic secret shapes at the boundary", () => {
  assert.equal(SYNTHETIC_TEACH_PROVENANCE_VECTORS.length, 20);
  for (const vector of SYNTHETIC_TEACH_PROVENANCE_VECTORS) {
    const out = redactSecretsAtBoundary(vector.text);
    assert.ok(out.includes("[redacted"), `${vector.name}: expected a redaction marker`);
    assert.ok(!out.includes(vector.raw), `${vector.name}: raw secret leaked`);
  }
});

test("showCommitLine redacts a fake secret smuggled in a commit message", () => {
  const dir = mkdtempSync(join(tmpdir(), "rocky-show-"));
  execFileSync("git", ["init", "-q"], { cwd: dir });
  execFileSync("git", ["config", "user.name", "Test Author"], { cwd: dir });
  execFileSync("git", ["config", "user.email", "author@example.com"], { cwd: dir });
  writeFileSync(join(dir, "a.ts"), "export const x = 1;\n", "utf8");
  execFileSync("git", ["add", "."], { cwd: dir });
  execFileSync("git", ["commit", "-qm", "ship feature sk-test-00000000000000000000 done"], { cwd: dir });
  const sha = execFileSync("git", ["rev-parse", "HEAD"], { cwd: dir, encoding: "utf8" }).trim();
  const hit = showCommitLine(sha, dir);
  assert.ok(hit !== undefined, "showCommitLine must resolve the fixture commit");
  assert.match(hit.commit, /^[0-9a-f]{7}$/);
  assert.ok(hit.subject.includes("[redacted"), "commit subject must carry a redaction marker");
  assert.ok(!hit.subject.includes("sk-test-00000000000000000000"), "raw fake secret must not survive the subject");
});

test("sanitizeMultilineBlock redacts secrets before flattening controls and preserves newlines", () => {
  const secret = "sk-ant-abcdefghijklmnopqrst123";
  const aws = "AKIAABCDEFGHIJKLMNOP";
  const input = `line1: \u001b[31m${secret}\u001b[0m ok\r\nline2:\x00${aws} ok\rline3:\u061Cok\x07done`;
  const out = sanitizeMultilineBlock(input);
  assert.ok(!out.includes(secret), "anthropic secret must be redacted");
  assert.ok(!out.includes(aws), "aws secret must be redacted");
  assert.ok(out.includes("[redacted anthropic key]"));
  assert.ok(out.includes("[redacted aws access key]"));
  assert.ok(!out.includes("\r"), "CR/CRLF must be normalized to LF");
  assert.ok(!out.includes("\x00"), "NUL must be flattened");
  assert.ok(!out.includes("\x07"), "BEL must be flattened");
  assert.ok(!out.includes("\u061C"), "invisible controls must be stripped");
  const lines = out.split("\n");
  assert.equal(lines.length, 3, `expected 3 preserved lines, got ${JSON.stringify(out)}`);
  assert.ok(lines[0]!.startsWith("line1:"));
  assert.ok(lines[1]!.startsWith("line2:"));
  assert.equal(lines[2], "line3:ok done");
});

test("redactSecretsAtBoundary redacts complete multiline PEM private key blocks", () => {
  const canary = "Q0FOQVJZX1BSSVZBVEVfS0VZX0JPRFlfTEVBSw==";
  const cases: ReadonlyArray<readonly [name: string, input: string, expected: string]> = [
    [
      "RSA",
      `before\n-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA0Z3VS5JJcds3xfn/ygWyF8PbnGy0AHB7Mhg\n${canary}\n-----END RSA PRIVATE KEY-----\nafter`,
      "before\n[redacted private key]\nafter",
    ],
    [
      "EC",
      `-----BEGIN EC PRIVATE KEY-----\n${canary}\n-----END EC PRIVATE KEY-----`,
      "[redacted private key]",
    ],
    [
      "PKCS#8",
      `-----BEGIN PRIVATE KEY-----\n${canary}\n-----END PRIVATE KEY-----`,
      "[redacted private key]",
    ],
    [
      "OpenSSH",
      `-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAAB\n${canary}\n-----END OPENSSH PRIVATE KEY-----`,
      "[redacted private key]",
    ],
    [
      "PGP private key block",
      `-----BEGIN PGP PRIVATE KEY BLOCK-----\nVersion: GnuPG v2\n\n${canary}\n=YJ4a\n-----END PGP PRIVATE KEY BLOCK-----`,
      "[redacted private key]",
    ],
    [
      "Encrypted PEM with RFC 1421 headers",
      `-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,0123456789ABCDEF\n\n${canary}\n-----END RSA PRIVATE KEY-----`,
      "[redacted private key]",
    ],
    [
      "CRLF line endings",
      `before\r\n-----BEGIN RSA PRIVATE KEY-----\r\nProc-Type: 4,ENCRYPTED\r\nDEK-Info: AES-128-CBC,0123456789ABCDEF\r\n\r\n${canary}\r\n-----END RSA PRIVATE KEY-----\r\nafter`,
      "before\r\n[redacted private key]\r\nafter",
    ],
    [
      "ANSI and invisible controls inside PEM block",
      `\u001b[31m-----BEGIN RSA PRIVATE KEY-----\u001b[0m\nQ0FO\u200BQVJZX1BSSVZBVEVfS0VZX0JPRFlfTEVBSw==\n-----END RSA PRIVATE KEY-----`,
      "[redacted private key]",
    ],
  ];

  for (const [name, input, expected] of cases) {
    const out = redactSecretsAtBoundary(input);
    assert.equal(out, expected, name);
    assert.ok(!out.includes(canary), `${name}: canary leaked`);
    assert.ok(!out.includes("-----END"), `${name}: footer leaked`);
  }
});

test("redactSecretsAtBoundary scrubs truncated PEM blocks without over-redacting prose", () => {
  const canary = "Q0FOQVJZX1BSSVZBVEVfS0VZX0JPRFlfTEVBSw==";

  const truncated = `-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA0Z3VS5JJcds3xfn/ygWyF8PbnGy0AHB7Mhg\n${canary}`;
  assert.equal(redactSecretsAtBoundary(truncated), "[redacted private key]");

  const truncatedEncrypted = `-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,0123456789ABCDEF\n\n${canary}\n-----END RSA PR`;
  assert.equal(redactSecretsAtBoundary(truncatedEncrypted), "[redacted private key]");

  const truncatedWithProse = `-----BEGIN RSA PRIVATE KEY-----\n${canary}\nError: permission denied`;
  assert.equal(redactSecretsAtBoundary(truncatedWithProse), "[redacted private key]\nError: permission denied");

  const headerWithProse = "-----BEGIN RSA PRIVATE KEY-----\nError: permission denied\nnext line";
  assert.equal(redactSecretsAtBoundary(headerWithProse), "[redacted private key]\nError: permission denied\nnext line");

  const headerWithSingleWord = "-----BEGIN RSA PRIVATE KEY-----\nafter";
  assert.equal(redactSecretsAtBoundary(headerWithSingleWord), "[redacted private key]\nafter");
});

test("redactSecretsAtBoundary handles large footer-less PEM inputs in linear time", () => {
  const body = `${"A".repeat(64)}\n`.repeat(5000);
  const input = `-----BEGIN RSA PRIVATE KEY-----\n${body}trailing prose`;
  const started = Date.now();
  const out = redactSecretsAtBoundary(input);
  const elapsedMs = Date.now() - started;
  assert.equal(out, "[redacted private key]\ntrailing prose");
  assert.ok(elapsedMs < 1000, `expected linear-time redaction, took ${elapsedMs}ms`);
});

test("stripPrivateTags replaces case-insensitive, multiline, and nested <private> blocks with [PRIVATE]", () => {
  assert.equal(PRIVATE_REDACTION_MARKER, "[PRIVATE]");
  assert.equal(
    stripPrivateTags("before <private>secret note</private> after"),
    "before [PRIVATE] after",
  );
  assert.equal(
    stripPrivateTags("before <PRIVATE>mixed</PrIvAtE> after"),
    "before [PRIVATE] after",
  );
  assert.equal(
    stripPrivateTags("before\n<private>line 1\nline 2\r\nline 3</private>\nafter"),
    "before\n[PRIVATE]\nafter",
  );
  assert.equal(
    stripPrivateTags("a <private>outer <private>inner</private> more</private> b"),
    "a [PRIVATE] b",
  );
  assert.equal(
    stripPrivateTags("a <private>one</private> b <private>two</private> c"),
    "a [PRIVATE] b [PRIVATE] c",
  );
  assert.equal(stripPrivateTags("<private></private>"), "[PRIVATE]");
});

test("stripPrivateTags handles unclosed and stray tags deterministically without dropping trailing logs", () => {
  assert.equal(
    stripPrivateTags("before <private>unclosed trailing log"),
    "before <private>unclosed trailing log",
  );
  assert.equal(
    stripPrivateTags("const items: Array<Private> = [];"),
    "const items: Array<Private> = [];",
  );
  assert.equal(
    stripPrivateTags("<private>outer <private>inner</private> tail"),
    "<private>outer [PRIVATE] tail",
  );
  assert.equal(
    stripPrivateTags("before </private> middle <private>hidden</private> after"),
    "before </private> middle [PRIVATE] after",
  );
});

test("redactSecretsAtBoundary strips <private> spans before secret regexes and still redacts outside or unclosed secrets", () => {
  const token = "sk-ant-abcdefghijklmnopqrst123";
  assert.equal(
    redactSecretsAtBoundary(`note <private>customer PII</private> with ${token}`),
    "note [PRIVATE] with [redacted anthropic key]",
  );
  assert.equal(
    redactSecretsAtBoundary(`before <private>${token}</private> after`),
    "before [PRIVATE] after",
  );
  assert.equal(
    redactSecretsAtBoundary(`<private>unclosed ${token} tail`),
    "<private>unclosed [redacted anthropic key] tail",
  );
  assert.equal(hasSecretRedaction("note [PRIVATE] done"), true);
});

test("stripPrivateTags and redactSecretsAtBoundary handle large unclosed and nested inputs in linear time", () => {
  const manyUnclosed = "<private>log line ".repeat(25_000);
  const startedUnclosed = Date.now();
  const outUnclosed = redactSecretsAtBoundary(manyUnclosed);
  const elapsedUnclosed = Date.now() - startedUnclosed;
  assert.equal(outUnclosed, manyUnclosed);
  assert.ok(elapsedUnclosed < 1000, `expected linear-time unclosed scan, took ${elapsedUnclosed}ms`);

  const deepNested = `${"<private>".repeat(10_000)}payload${"</private>".repeat(10_000)}`;
  const startedNested = Date.now();
  const outNested = redactSecretsAtBoundary(deepNested);
  const elapsedNested = Date.now() - startedNested;
  assert.equal(outNested, "[PRIVATE]");
  assert.ok(elapsedNested < 1000, `expected linear-time nested scan, took ${elapsedNested}ms`);
});