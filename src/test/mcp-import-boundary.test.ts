import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import ts from "typescript";

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const sourceRoot = join(repoRoot, "src");
const entry = join(sourceRoot, "commands", "mcp.ts");
const boundaryFixtures = join(repoRoot, "test", "fixtures", "mcp", "import-boundary");

function descendants(root: string): string[] {
  const output: string[] = [];
  for (const name of readdirSync(root).sort()) {
    const path = join(root, name);
    if (statSync(path).isDirectory()) output.push(...descendants(path));
    else if (path.endsWith(".ts")) output.push(path);
  }
  return output;
}

interface SourceImport {
  specifier: string;
  statement: string;
  importedNames: readonly string[];
}

function namedBindings(bindings: ts.NamedImportBindings | undefined): string[] {
  if (bindings === undefined) return [];
  if (ts.isNamespaceImport(bindings)) return ["*"];
  return bindings.elements.map((element) => element.propertyName?.text ?? element.name.text);
}

function sourceImports(path: string): SourceImport[] {
  const source = readFileSync(path, "utf8");
  const syntax = ts.createSourceFile(path, source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS);
  const imports: SourceImport[] = [];
  const add = (specifier: string, node: ts.Node, importedNames: readonly string[]): void => {
    imports.push({ specifier, statement: node.getText(syntax), importedNames });
  };
  const visit = (node: ts.Node): void => {
    if (ts.isImportDeclaration(node) && ts.isStringLiteral(node.moduleSpecifier)) {
      const clause = node.importClause;
      add(node.moduleSpecifier.text, node, [
        ...(clause?.name === undefined ? [] : ["default"]),
        ...namedBindings(clause?.namedBindings),
      ]);
    } else if (ts.isExportDeclaration(node) && node.moduleSpecifier !== undefined && ts.isStringLiteral(node.moduleSpecifier)) {
      const names = node.exportClause === undefined || ts.isNamespaceExport(node.exportClause)
        ? ["*"]
        : node.exportClause.elements.map((element) => element.propertyName?.text ?? element.name.text);
      add(node.moduleSpecifier.text, node, names);
    } else if (ts.isCallExpression(node) && node.expression.kind === ts.SyntaxKind.ImportKeyword && node.arguments.length === 1) {
      const argument = node.arguments[0];
      if (ts.isStringLiteral(argument) || ts.isNoSubstitutionTemplateLiteral(argument)) {
        add(argument.text, node, ["*"]);
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(syntax);
  return imports;
}

function sourceTarget(importer: string, specifier: string): string {
  const resolved = resolve(dirname(importer), specifier);
  return resolved.endsWith(".js") ? `${resolved.slice(0, -3)}.ts` : resolved;
}

const FILESYSTEM_MUTATIONS = new Set([
  "appendFile", "appendFileSync", "chmod", "chmodSync", "chown", "chownSync",
  "copyFile", "copyFileSync", "cp", "cpSync", "createWriteStream", "fchmod", "fchmodSync",
  "fchown", "fchownSync", "fdatasync", "fdatasyncSync", "fsync", "fsyncSync", "ftruncate",
  "ftruncateSync", "futimes", "futimesSync", "link", "linkSync", "lchmod", "lchmodSync",
  "lchown", "lchownSync", "lutimes", "lutimesSync", "mkdir", "mkdirSync", "mkdtemp",
  "mkdtempSync", "open", "openSync", "promises", "rename", "renameSync", "rm", "rmSync", "rmdir",
  "rmdirSync", "symlink", "symlinkSync", "truncate", "truncateSync", "unlink", "unlinkSync",
  "utimes", "utimesSync", "write", "writeFile", "writeFileSync", "writeSync", "writev", "writevSync",
]);
const READ_ONLY_OPEN_SYNC_PATHS = new Set([
  "core/anchor-status.ts",
  "core/fs-safety.ts",
  "core/memory-read.ts",
  "desk/cards-read.ts",
]);

function assertReadOnlyImport(imported: SourceImport, localPath: string): void {
  if (["fs", "node:fs", "fs/promises", "node:fs/promises"].includes(imported.specifier)) {
    // Audited read-only readers open with O_RDONLY | O_NOFOLLOW | O_NONBLOCK and verify descriptor identity.
    const auditedReadOnlyOpenSync = READ_ONLY_OPEN_SYNC_PATHS.has(localPath) && imported.specifier === "node:fs";
    const mutation = imported.importedNames.find((name) =>
      name === "*" || name === "default" ||
      (FILESYSTEM_MUTATIONS.has(name) && !(name === "openSync" && auditedReadOnlyOpenSync)));
    assert.equal(mutation, undefined,
      `filesystem mutation import reachable from ${localPath}: ${mutation ?? "unknown"}`);
    return;
  }
  const writer = imported.importedNames.find((name) =>
    /^(?:append\w*|record\w*|save\w*|write\w*|clearPendingIfResolved)$/.test(name));
  assert.equal(writer, undefined, `writer import reachable from ${localPath}: ${writer ?? "unknown"}`);
}

function* sourceGraph(roots: readonly string[], graphSourceRoot: string) {
  const reachable = new Set<string>();
  const pending = [...roots];

  while (pending.length > 0) {
    const path = pending.pop()!;
    if (reachable.has(path)) continue;
    reachable.add(path);
    const localPath = relative(graphSourceRoot, path).replaceAll("\\", "/");
    const imports = sourceImports(path);
    yield { path, localPath, imports };
    for (const imported of imports) {
      if (!imported.specifier.startsWith(".")) continue;
      const target = sourceTarget(path, imported.specifier);
      assert.ok(existsSync(target), `unresolved relative import ${imported.specifier} from ${localPath}`);
      pending.push(target);
    }
  }
}

function assertReadOnlyGraph(roots: readonly string[], graphSourceRoot: string, allowed: ReadonlySet<string>): void {
  const reachable = new Set<string>();
  for (const { localPath, imports } of sourceGraph(roots, graphSourceRoot)) {
    reachable.add(localPath);
    assert.ok(allowed.has(localPath), `forbidden MCP dependency: ${localPath}`);
    assert.doesNotMatch(localPath, /(?:^|\/)(?:run|hook|setup|model)(?:[.-]|\.ts$)|^ui\//);
    for (const imported of imports) assertReadOnlyImport(imported, localPath);
  }
  for (const forbidden of [
    "core/memory.ts",
    "commands/run.ts",
    "commands/hook.ts",
    "ui/rocky.ts",
  ]) {
    assert.equal(reachable.has(forbidden), false);
  }
}

test("MCP source graph reaches only explicitly allowlisted read-only modules; writable core modules stay forbidden", () => {
  assert.ok(existsSync(entry), "src/commands/mcp.ts must be the MCP process boundary");
  const roots = [entry, ...descendants(join(sourceRoot, "mcp"))];
  const harnessRegistry = "setup/harness-registry.ts";
  assert.deepEqual(sourceImports(join(sourceRoot, harnessRegistry)), [], "the harness registry must stay data-only");
  const allowed = new Set([
    "commands/mcp.ts",
    "commands/cli-args.ts",
    // Audited read-side standing engine: bounded O_RDONLY | O_NOFOLLOW |
    // O_NONBLOCK reads with descriptor identity checks, reached through
    // core/dictionary.ts and core/memory-query.ts; it never writes memory or disk.
    "core/anchor-status.ts",
    // Audited pure attempt-history grouping, card joining, and selection: reads
    // caller-supplied records and cards only, never touches the filesystem or writers.
    "core/attempt-cards.ts",
    "core/attempts.ts",
    // Audited pure lexical block-path helpers: zero imports, no filesystem access.
    "core/block-paths.ts",
    "core/config-read.ts",
    // Audited pure keyword matcher and static explanation table: their only
    // import is core/fingerprint.ts and neither touches the filesystem. Both
    // are reached through core/dictionary.ts, whose `rationalesForFile` serves
    // why_file.
    "core/concepts.ts",
    "core/cs-explain.ts",
    "core/dictionary.ts",
    // Audited read-only helper: desk/cards-read.ts imports only pure
    // `gitRootFor` (walks parent directories using injected `existsSync`).
    // `execFileSync` in this module is only used by other functions never
    // imported or called by MCP.
    "core/compare-data.ts",
    // Audited pure predicate: no imports, no filesystem access; read-side
    // retrieval filtering only (retrieval-quality spec, step 0).
    "core/envelope.ts",
    "core/fingerprint.ts",
    // Audited filesystem identity/capability helpers and bounded O_RDONLY |
    // O_NOFOLLOW | O_NONBLOCK confined file readers; MCP never calls mutation
    // APIs through this module.
    "core/fs-safety.ts",
    "core/git-diff.ts",
    // Audited read-only repo-invariant overlay: in-process `.git` walk (statSync)
    // and a bounded no-follow read through core/anchor-status.ts; no `git`
    // subprocess, no writes. Reached through core/dictionary.ts and core/memory-query.ts.
    "core/invariants.ts",
    // Read-only write toggle and shared identifier validation.
    "core/mcp-write-input.ts",
    "core/memory-query.ts",
    "core/memory-read.ts",
    "core/package-info.ts",
    // Audited pure sanitizer: no imports or filesystem side effects.
    "core/redact.ts",
    // Audited read-only 1-hop import parser & path resolver: delegates bounded
    // reads to core/anchor-status.ts, zero node:fs imports, never writes disk.
    "core/related-files.ts",
    "core/state-paths.ts",
    "core/terminal-sanitize.ts",
    // Audited teach modules: teachLookup/teachFromCards/buildLadder/renderers
    // read caller-supplied records, cards, and file text, or bounded read-only
    // neighbor files through defaultTeachNeighbor; they never write memory or disk.
    "core/teach.ts",
    "core/teach-cards.ts",
    "core/teach-ladder.ts",
    "core/teach-render.ts",
    // Audited Desk read-only change-card reader & pure text classifier.
    "desk/card-text.ts",
    "desk/cards-read.ts",
    // Audited pure record parsing, validation, and path matching split out of cards-read.
    "desk/cards-record.ts",
    "ai/ollama.ts",
    "ai/port.ts",
    "ai/recall-ai.ts",
    "ai/schema.ts",
    "mcp/attempts-projection.ts",
    "mcp/expectation-broker.ts",
    "mcp/privacy.ts",
    "mcp/protocol.ts",
    "mcp/server.ts",
    "mcp/stdio.ts",
    "mcp/tools.ts",
    // Listening v1 read-only projection side: tools import only
    // these. graph-store and event-log-read project durable state,
    // repo-consent-read gates on explicit consent, cards-path resolves paths.
    // Writer modules (event-log, consent, collector, watcher, hook-ingress) stay out.
    "listening/types.ts",
    "listening/event-codec.ts",
    "listening/store-paths.ts",
    "listening/cards-path.ts",
    "listening/event-log-read.ts",
    "listening/repo-consent-read.ts",
    "listening/graph-store.ts",
    harnessRegistry,
  ]);
  for (const writable of ["core/config.ts", "core/memory.ts", "core/watch-log.ts"] as const) {
    assert.equal(allowed.has(writable), false, `writable core module must remain outside MCP allowlist: ${writable}`);
  }
  assertReadOnlyGraph(roots, sourceRoot, allowed);
});

test("only expectation-broker spawns the Rocky CLI from the MCP graph", () => {
  const processImports: Record<string, readonly string[]> = {};
  const execPathUsers: string[] = [];
  for (const { path, localPath, imports } of sourceGraph([entry], sourceRoot)) {
    assert.notEqual(localPath, "core/memory.ts");
    const names = imports.filter(({ specifier }) => specifier === "child_process" || specifier === "node:child_process")
      .flatMap(({ importedNames }) => importedNames);
    if (names.length > 0) processImports[localPath] = names;
    if (readFileSync(path, "utf8").includes("process.execPath")) execPathUsers.push(localPath);
  }
  assert.deepEqual(processImports, {
    "core/git-diff.ts": ["spawnSync"],
    "core/compare-data.ts": ["execFileSync"],
    "mcp/expectation-broker.ts": ["spawn"],
  });
  assert.deepEqual(execPathUsers.sort(), ["commands/mcp.ts", "mcp/expectation-broker.ts"]);
});

test("MCP graph rejects a forbidden module reached through export-from", () => {
  assert.throws(
    () => assertReadOnlyGraph(
      [join(boundaryFixtures, "export-entry.ts")],
      boundaryFixtures,
      new Set(["export-entry.ts"]),
    ),
    /forbidden MCP dependency: export-forbidden\.ts/,
  );
});

test("MCP graph rejects a forbidden module reached through literal dynamic import", () => {
  assert.throws(
    () => assertReadOnlyGraph(
      [join(boundaryFixtures, "dynamic-entry.ts")],
      boundaryFixtures,
      new Set(["dynamic-entry.ts"]),
    ),
    /forbidden MCP dependency: dynamic-forbidden\.ts/,
  );
});

test("MCP graph rejects direct node:fs mutation imports", () => {
  assert.throws(
    () => assertReadOnlyGraph(
      [join(boundaryFixtures, "write-entry.ts")],
      boundaryFixtures,
      new Set(["write-entry.ts"]),
    ),
    /filesystem mutation import reachable from write-entry\.ts: writeFileSync/,
  );
});

for (const fixture of [
  { file: "fs-promises-entry.ts", capability: "promises" },
  { file: "fs-writev-entry.ts", capability: "writev" },
  { file: "fs-writev-sync-entry.ts", capability: "writevSync" },
  { file: "fs-open-sync-entry.ts", capability: "openSync" },
  { file: "fs-default-entry.ts", capability: "default" },
  { file: "fs-namespace-entry.ts", capability: "*" },
  { file: "fs-dynamic-entry.ts", capability: "*" },
  { file: "fs-promises-dynamic-entry.ts", capability: "*" },
] as const) {
  test(`MCP graph rejects broad or writable filesystem capability from ${fixture.file}`, () => {
    assert.throws(
      () => assertReadOnlyGraph(
        [join(boundaryFixtures, fixture.file)],
        boundaryFixtures,
        new Set([fixture.file]),
      ),
      (error: unknown) => {
        assert.ok(error instanceof assert.AssertionError);
        assert.equal(error.message.split("\n", 1)[0],
          `filesystem mutation import reachable from ${fixture.file}: ${fixture.capability}`);
        return true;
      },
    );
  });
}

test("MCP graph allows explicitly named read-only node:fs functions", () => {
  assert.doesNotThrow(() => assertReadOnlyGraph(
    [join(boundaryFixtures, "fs-read-entry.ts")],
    boundaryFixtures,
    new Set(["fs-read-entry.ts"]),
  ));
});
