import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { execFileSync } from "node:child_process";
import { monitorEventLoopDelay } from "node:perf_hooks";

import { startGui, type GuiHandle } from "../gui/server.js";
import { loadMemoryChecked } from "../core/memory-read.js";
import {
  resolveGitDiff,
  firstShaAfter,
  GIT_DIFF_MAX_BYTES,
  GIT_DIFF_TIMEOUT_MS,
} from "../core/git-diff.js";
import {
  diffFor,
  getCachedDiff,
  defaultDiffIo,
  clearDiffCache,
  clearTrueCaseCache,
  fileIndex,
  type CompareRec,
} from "../core/compare-data.js";
import { bundleGroups, type BundleInput } from "../core/bundle-groups.js";
import { repoForPath, type RepoCache } from "../core/repo-groups.js";
import {
  DEFAULT_GIT_CONCURRENCY,
  createConcurrencyPool,
  resolveGitDiffAsync,
  firstShaAfterAsync,
  runGitSafeAsync,
} from "../gui/async-git-diff.js";
import {
  diffForAsync,
  getCachedDiffAsync,
  defaultDiffIoAsync,
  clearAsyncDiffCache,
  clearAsyncTrueCaseCache,
  type AsyncDiffIo,
} from "../gui/async-compare-data.js";

function hermetic(): { home: string; root: string } {
  const home = mkdtempSync(join(tmpdir(), "rocky-async-home-"));
  const root = mkdtempSync(join(tmpdir(), "rocky-async-root-"));
  process.env.ROCKY_HOME = home;
  return { home, root };
}

function seedMemory(home: string, records: unknown[]): void {
  writeFileSync(join(home, "memory.jsonl"), records.map((r) => JSON.stringify(r)).join("\n") + "\n");
}

function initGitRepo(dir: string): void {
  execFileSync("git", ["init"], { cwd: dir, stdio: "ignore" });
  execFileSync("git", ["config", "user.email", "tester@rocky.local"], { cwd: dir, stdio: "ignore" });
  execFileSync("git", ["config", "user.name", "Rocky Tester"], { cwd: dir, stdio: "ignore" });
}

function commitFile(dir: string, rel: string, content: string, message: string): string {
  writeFileSync(join(dir, rel), content, "utf8");
  execFileSync("git", ["add", rel], { cwd: dir, stdio: "ignore" });
  execFileSync("git", ["commit", "-m", message], { cwd: dir, stdio: "ignore" });
  return execFileSync("git", ["rev-parse", "HEAD"], { cwd: dir, encoding: "utf8" }).trim();
}

async function withGui(root: string, run: (h: GuiHandle) => Promise<void>): Promise<void> {
  const handle = await startGui({ port: 0, root });
  try {
    await run(handle);
  } finally {
    await handle.close();
  }
}

async function apiJson(h: GuiHandle, path: string): Promise<{ status: number; body: any }> {
  const res = await fetch(`http://127.0.0.1:${h.port}${path}`, {
    headers: { "X-Rocky-Token": h.token, "Content-Type": "application/json" },
  });
  return { status: res.status, body: await res.json().catch(() => null) };
}

test("async git-diff and compare-data match synchronous baseline byte-for-byte", async (t) => {
  const previousHome = process.env.ROCKY_HOME;
  const { home, root } = hermetic();
  t.after(() => {
    clearDiffCache();
    clearTrueCaseCache();
    clearAsyncDiffCache();
    clearAsyncTrueCaseCache();
    if (previousHome === undefined) delete process.env.ROCKY_HOME;
    else process.env.ROCKY_HOME = previousHome;
    for (const dir of [home, root]) rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  });

  initGitRepo(root);
  const sha1 = commitFile(root, "alpha.ts", "export const a = 1;\n", "commit 1");
  const commitTs = Date.now();
  const sha2 = commitFile(
    root,
    "alpha.ts",
    'export const a = 2;\nexport const tok = "ghp_123456789012345678901234567890123456";\n',
    "commit 2",
  );

  // 1. resolveGitDiffAsync vs resolveGitDiff by commit SHA (including secret redaction)
  const syncByHead = resolveGitDiff({ head: sha2, file: "alpha.ts", cwd: root });
  const asyncByHead = await resolveGitDiffAsync({ head: sha2, file: "alpha.ts", cwd: root });
  assert.deepEqual(asyncByHead, syncByHead);
  assert.ok(asyncByHead?.diff.includes("[redacted"));

  // 2. resolveGitDiffAsync vs resolveGitDiff by time window
  const syncByTs = resolveGitDiff({ ts: commitTs, file: "alpha.ts", cwd: root });
  const asyncByTs = await resolveGitDiffAsync({ ts: commitTs, file: "alpha.ts", cwd: root });
  assert.deepEqual(asyncByTs, syncByTs);

  // 3. firstShaAfterAsync vs firstShaAfter (graph-based)
  const syncAfter = firstShaAfter(root, "alpha.ts", { base: sha1, ts: commitTs - 10_000 });
  const asyncAfter = await firstShaAfterAsync(root, "alpha.ts", { base: sha1, ts: commitTs - 10_000 });
  assert.equal(asyncAfter, sha2);
  assert.equal(asyncAfter, syncAfter);

  // 4. Uncommitted diff parity
  writeFileSync(join(root, "alpha.ts"), "export const a = 3;\n", "utf8");
  const syncUncommitted = resolveGitDiff({ file: "alpha.ts", cwd: root });
  const asyncUncommitted = await resolveGitDiffAsync({ file: "alpha.ts", cwd: root });
  assert.deepEqual(asyncUncommitted, syncUncommitted);
  assert.equal(asyncUncommitted?.commit, "uncommitted");

  // 5. diffForAsync vs diffFor parity across record types
  const filePath = join(root, "alpha.ts").replace(/\\/g, "/");
  const recs: CompareRec[] = [
    { kind: "explain", ts: commitTs, cwd: root, source: "agent:test", machine: false, head: sha2 },
    { kind: "rationale", ts: commitTs - 5000, cwd: root, source: "notify", machine: false, baseHead: sha1 },
    { kind: "explain", ts: commitTs + 5000, cwd: root, source: "agent:test", machine: false },
    {
      kind: "explain",
      ts: commitTs,
      cwd: root,
      source: "agent:test",
      machine: false,
      baseHead: sha1,
      snapshot: "@@ -1 +1 @@\n-old\n+new",
    },
  ];
  for (const rec of recs) {
    clearDiffCache();
    clearTrueCaseCache();
    clearAsyncDiffCache();
    clearAsyncTrueCaseCache();
    const syncOut = diffFor(filePath, rec, defaultDiffIo);
    const asyncOut = await diffForAsync(filePath, rec, defaultDiffIoAsync);
    assert.deepEqual(asyncOut, syncOut);
  }
});

test("HTTP /api/home and /api/files complete quickly while slow async git diff is in flight on /api/bundles and /api/compare", async (t) => {
  const previousHome = process.env.ROCKY_HOME;
  const { home, root } = hermetic();
  t.after(() => {
    clearAsyncDiffCache();
    clearAsyncTrueCaseCache();
    if (previousHome === undefined) delete process.env.ROCKY_HOME;
    else process.env.ROCKY_HOME = previousHome;
    for (const dir of [home, root]) rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  });

  initGitRepo(root);
  const sha = commitFile(root, "slow.ts", "export const slow = 1;\n", "initial");
  const filePath = join(root, "slow.ts").replace(/\\/g, "/");
  seedMemory(home, [{
    kind: "explain",
    id: "slow-1",
    v: 1,
    ts: Date.now() - 1000,
    cwd: root,
    path: "slow.ts",
    source: "agent:test",
    head: sha,
    code: "export const slow = 1;",
    business: "slow diff test",
    snippet: "export const slow = 1;",
  }]);

  let releaseSlowDiff!: () => void;
  let diffStartedResolve!: () => void;
  const diffStarted = new Promise<void>((r) => { diffStartedResolve = r; });
  const slowGate = new Promise<void>((r) => { releaseSlowDiff = r; });

  const firstResolveMock = t.mock.method(defaultDiffIoAsync, "resolve", async () => {
    diffStartedResolve();
    await slowGate;
    return { commit: sha.slice(0, 7), diff: "@@ -0,0 +1 @@\n+export const slow = 1;" };
  });

  await withGui(root, async (h) => {
    let bundlesSettled = false;
    const bundlesPromise = apiJson(h, "/api/bundles").finally(() => {
      bundlesSettled = true;
    });
    try {
      await diffStarted;

      // While /api/bundles is suspended awaiting the slow async git diff,
      // /api/home and /api/files must complete without waiting for it.
      const [homeRes, filesRes] = await Promise.all([
        apiJson(h, "/api/home"),
        apiJson(h, "/api/files"),
      ]);

      assert.equal(bundlesSettled, false, "/api/bundles must still be in flight when /api/home and /api/files complete");
      assert.equal(homeRes.status, 200);
      assert.equal(homeRes.body.total, 1);
      assert.equal(filesRes.status, 200);
      assert.equal(filesRes.body.length, 1);
    } finally {
      releaseSlowDiff();
      firstResolveMock.mock.restore();
    }

    const bundlesRes = await bundlesPromise;
    assert.equal(bundlesRes.status, 200);
    assert.equal(bundlesRes.body.bundles.length, 1);

    // Also verify /api/compare with a fresh cache miss
    clearAsyncDiffCache();
    let releaseCompare!: () => void;
    let compareStartedResolve!: () => void;
    const compareStarted = new Promise<void>((r) => { compareStartedResolve = r; });
    const compareGate = new Promise<void>((r) => { releaseCompare = r; });
    const secondResolveMock = t.mock.method(defaultDiffIoAsync, "resolve", async () => {
      compareStartedResolve();
      await compareGate;
      return { commit: sha.slice(0, 7), diff: "@@ -0,0 +1 @@\n+export const slow = 1;" };
    });

    let compareSettled = false;
    const comparePromise = apiJson(h, `/api/compare?path=${encodeURIComponent(filePath)}`).finally(() => {
      compareSettled = true;
    });
    try {
      await compareStarted;
      const homeWhileCompare = await apiJson(h, "/api/home");
      assert.equal(compareSettled, false, "/api/compare must still be in flight when /api/home completes");
      assert.equal(homeWhileCompare.status, 200);
    } finally {
      releaseCompare();
      secondResolveMock.mock.restore();
    }

    const compareRes = await comparePromise;
    assert.equal(compareRes.status, 200);
    assert.equal(compareRes.body.changes.length, 1);
  });
});

test("parallel /api/compare requests coalesce cache misses and concurrency pool enforces subprocess cap", async (t) => {
  const previousHome = process.env.ROCKY_HOME;
  const { home, root } = hermetic();
  t.after(() => {
    clearAsyncDiffCache();
    clearAsyncTrueCaseCache();
    if (previousHome === undefined) delete process.env.ROCKY_HOME;
    else process.env.ROCKY_HOME = previousHome;
    for (const dir of [home, root]) rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  });

  initGitRepo(root);
  const sha = commitFile(root, "shared.ts", "export const shared = 1;\n", "initial");
  const filePath = join(root, "shared.ts").replace(/\\/g, "/");
  seedMemory(home, [{
    kind: "explain",
    id: "coalesce-1",
    v: 1,
    ts: Date.now() - 2000,
    cwd: root,
    path: "shared.ts",
    source: "agent:test",
    head: sha,
    code: "export const shared = 1;",
    business: "coalesce test",
    snippet: "export const shared = 1;",
  }]);

  let resolveCalls = 0;
  let lsFilesCalls = 0;
  t.mock.method(defaultDiffIoAsync, "lsFiles", async () => {
    lsFilesCalls += 1;
    await new Promise((r) => setTimeout(r, 30));
    return ["shared.ts"];
  });
  t.mock.method(defaultDiffIoAsync, "resolve", async () => {
    resolveCalls += 1;
    await new Promise((r) => setTimeout(r, 40));
    return { commit: sha.slice(0, 7), diff: "@@ -0,0 +1 @@\n+export const shared = 1;" };
  });

  await withGui(root, async (h) => {
    const results = await Promise.all(
      Array.from({ length: 8 }, () => apiJson(h, `/api/compare?path=${encodeURIComponent(filePath)}`)),
    );
    for (const res of results) {
      assert.equal(res.status, 200);
      assert.equal(res.body.changes.length, 1);
      assert.equal(res.body.changes[0].commit, sha.slice(0, 7));
    }
    assert.equal(resolveCalls, 1, "8 parallel /api/compare requests must execute only 1 resolve lookup");
    assert.equal(lsFilesCalls, 1, "8 parallel /api/compare requests must execute only 1 ls-files lookup");
  });

  // Verify bounded concurrency pool never exceeds configured limit on real git subprocesses
  const cap = 2;
  const pool = createConcurrencyPool(cap);
  let maxObservedActive = 0;
  const tasks = Array.from({ length: 10 }, () =>
    pool.run(async () => {
      if (pool.active > maxObservedActive) maxObservedActive = pool.active;
      await new Promise((r) => setTimeout(r, 15));
      if (pool.active > maxObservedActive) maxObservedActive = pool.active;
      return true;
    }),
  );
  await Promise.all(tasks);
  assert.ok(maxObservedActive <= cap, `active tasks (${maxObservedActive}) must never exceed cap (${cap})`);
  assert.equal(maxObservedActive, cap, `pool should utilize up to cap (${cap}) concurrent tasks`);
  assert.equal(pool.active, 0);
  assert.equal(pool.queued, 0);
  assert.ok(DEFAULT_GIT_CONCURRENCY >= 4 && DEFAULT_GIT_CONCURRENCY <= 6);

  // Also verify runGitSafeAsync respects pool cap
  const gitPool = createConcurrencyPool(2);
  let maxGitActive = 0;
  const gitRuns = Array.from({ length: 6 }, () => {
    const p = runGitSafeAsync(["rev-parse", "HEAD"], { cwd: root, pool: gitPool });
    if (gitPool.active > maxGitActive) maxGitActive = gitPool.active;
    return p;
  });
  const gitResults = await Promise.all(gitRuns);
  assert.ok(maxGitActive <= 2, `active git subprocesses (${maxGitActive}) must not exceed pool cap 2`);
  for (const r of gitResults) {
    assert.equal(r.code, 0);
    assert.equal(r.stdout.trim(), sha);
  }
});

test("transient errors and timeouts evict in-flight entries and never poison future requests", async (t) => {
  t.after(() => {
    clearAsyncDiffCache();
    clearAsyncTrueCaseCache();
  });

  let attempt = 0;
  const flakyIo: AsyncDiffIo = {
    exists: async () => true,
    lsFiles: async () => ["flaky.ts"],
    resolve: async () => {
      attempt += 1;
      if (attempt === 1) {
        throw new Error("transient git failure");
      }
      return { commit: "abc1234", diff: "@@ -1 +1 @@\n-old\n+new" };
    },
    lastShaBefore: async () => "",
    firstShaAfter: async () => "",
  };

  const rec: CompareRec = {
    kind: "explain",
    ts: 9_000_000,
    cwd: "/repo",
    source: "agent:test",
    machine: false,
    head: "abc1234",
  };

  const first = await getCachedDiffAsync("/repo/flaky.ts", rec, flakyIo);
  assert.equal(attempt, 1);
  assert.deepEqual(first.rows.map((r) => r.t), ["(git diff unavailable)"]);

  const second = await getCachedDiffAsync("/repo/flaky.ts", rec, flakyIo);
  assert.equal(attempt, 2, "second call must retry after transient error");
  assert.equal(second.commit, "abc1234");
  assert.ok(second.rows.some((r) => r.k === "+"));

  const third = await getCachedDiffAsync("/repo/flaky.ts", rec, flakyIo);
  assert.equal(attempt, 2, "successful result must now be served from cache");
  assert.deepEqual(third, second);
});

test("/api/moments?strict=1 filters overlapping lines using already-resolved async diffs", async (t) => {
  const previousHome = process.env.ROCKY_HOME;
  const { home, root } = hermetic();
  t.after(() => {
    clearAsyncDiffCache();
    clearAsyncTrueCaseCache();
    if (previousHome === undefined) delete process.env.ROCKY_HOME;
    else process.env.ROCKY_HOME = previousHome;
    for (const dir of [home, root]) rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  });

  initGitRepo(root);
  const baseLines = Array.from({ length: 40 }, (_, i) => `const line${i + 1} = ${i + 1};`);
  commitFile(root, "lines.ts", baseLines.join("\n") + "\n", "base");

  const editTop = [...baseLines];
  editTop[1] = "const line2 = 200;";
  const shaTop = commitFile(root, "lines.ts", editTop.join("\n") + "\n", "edit top");

  const editBottom = [...editTop];
  editBottom[35] = "const line36 = 3600;";
  const shaBottom = commitFile(root, "lines.ts", editBottom.join("\n") + "\n", "edit bottom");

  const filePath = join(root, "lines.ts").replace(/\\/g, "/");
  const now = Date.now();
  seedMemory(home, [
    {
      kind: "triple",
      id: "m-top",
      ts: now - 2000,
      cwd: root,
      schemaV: 1,
      agent: "claude-code",
      origin: "agent-hook",
      intent: { text: "top edit" },
      mechanism: {
        head: shaTop,
        files: [{ path: "lines.ts", plusMinus: [1, 1], props: [] }],
        truncatedFiles: 0,
        coverageStatus: "complete",
        baseline: "captured",
      },
    },
    {
      kind: "triple",
      id: "m-bottom",
      ts: now - 1000,
      cwd: root,
      schemaV: 1,
      agent: "claude-code",
      origin: "agent-hook",
      intent: { text: "bottom edit" },
      mechanism: {
        head: shaBottom,
        files: [{ path: "lines.ts", plusMinus: [1, 1], props: [] }],
        truncatedFiles: 0,
        coverageStatus: "complete",
        baseline: "captured",
      },
    },
  ]);

  await withGui(root, async (h) => {
    const allRes = await apiJson(h, `/api/moments?path=${encodeURIComponent(filePath)}`);
    assert.equal(allRes.status, 200);
    assert.equal(allRes.body.length, 2);

    const anchorId = allRes.body[0].id;
    const strictRes = await apiJson(
      h,
      `/api/moments?path=${encodeURIComponent(filePath)}&strict=1&near=${encodeURIComponent(anchorId)}`,
    );
    assert.equal(strictRes.status, 200);
    assert.equal(strictRes.body.length, 1, "strict=1 must exclude non-overlapping line edits");
    assert.equal(strictRes.body[0].id, anchorId);
  });
});

test("40-record synthetic repo keeps event loop responsive and matches sync bundle output", async (t) => {
  const previousHome = process.env.ROCKY_HOME;
  const { home, root } = hermetic();
  t.after(() => {
    clearDiffCache();
    clearTrueCaseCache();
    clearAsyncDiffCache();
    clearAsyncTrueCaseCache();
    if (previousHome === undefined) delete process.env.ROCKY_HOME;
    else process.env.ROCKY_HOME = previousHome;
    for (const dir of [home, root]) rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  });

  initGitRepo(root);
  const shas: string[] = [];
  for (let i = 0; i < 8; i += 1) {
    const file = `mod-${i}.ts`;
    const sha = commitFile(root, file, `export const v${i} = ${i};\n`, `add ${file}`);
    shas.push(sha);
  }

  const baseTs = Date.now() - 60_000;
  const memRecords = Array.from({ length: 40 }, (_, idx) => {
    const fileIdx = idx % 8;
    if (idx % 2 === 0) {
      return {
        kind: "triple",
        id: `bench-${idx}`,
        ts: baseTs + idx * 100,
        cwd: root,
        schemaV: 1,
        agent: "claude-code",
        origin: "agent-hook",
        intent: { text: `record ${idx}` },
        mechanism: {
          head: shas[fileIdx],
          files: [{ path: `mod-${fileIdx}.ts`, plusMinus: [1, 0], props: [] }],
          truncatedFiles: 0,
          coverageStatus: "complete",
          baseline: "captured",
        },
      };
    }
    return {
      kind: "explain",
      id: `bench-${idx}`,
      v: 1,
      ts: baseTs + idx * 100,
      cwd: root,
      path: `mod-${fileIdx}.ts`,
      source: "agent:test",
      code: `export const v${fileIdx} = ${fileIdx};`,
      business: `record ${idx}`,
      snippet: `export const v${fileIdx} = ${fileIdx};`,
    };
  });
  seedMemory(home, memRecords);

  // Compute sync baseline bundle output from the exact same loaded records
  const loaded = loadMemoryChecked().records;
  assert.equal(loaded.length, 40, "all 40 seeded records must load cleanly");
  const files = fileIndex(loaded);
  const repos: RepoCache = new Map();
  const syncInputs: BundleInput[] = [];
  for (const file of files) {
    const repo = (await repoForPath(file.path, repos)) ?? "";
    for (const rec of file.recs) {
      const diff = getCachedDiff(file.path, rec, defaultDiffIo);
      syncInputs.push({ path: file.path, repo, rec, diff });
    }
  }
  const syncGrouped = bundleGroups(syncInputs);

  // Run async /api/bundles on cold cache while monitoring event loop delay
  clearAsyncDiffCache();
  clearAsyncTrueCaseCache();

  await withGui(root, async (h) => {
    const histogram = monitorEventLoopDelay({ resolution: 1 });
    let lastTick = performance.now();
    let maxTickGapMs = 0;
    let ticks = 0;
    histogram.enable();
    const timer = setInterval(() => {
      const now = performance.now();
      const gap = now - lastTick;
      if (gap > maxTickGapMs) maxTickGapMs = gap;
      lastTick = now;
      ticks += 1;
    }, 10);

    const reqStart = performance.now();
    const bundlesRes = await apiJson(h, "/api/bundles");
    const reqDurationMs = performance.now() - reqStart;

    clearInterval(timer);
    histogram.disable();

    assert.equal(bundlesRes.status, 200);
    assert.deepEqual(bundlesRes.body.bundles, syncGrouped.bundles);
    assert.equal(bundlesRes.body.unattributed, syncGrouped.unattributed.length);

    // Verify the event loop remained responsive (timer ticks fired while
    // /api/bundles was resolving 40 git diffs) and median lag stayed bounded
    // even under parallel CI runner CPU contention.
    if (reqDurationMs >= 30) {
      assert.ok(ticks >= 1, `expected timer ticks while /api/bundles ran (${reqDurationMs.toFixed(1)}ms), got ticks=${ticks}`);
    }
    const p50DelayMs = histogram.percentile(50) / 1e6;
    const maxDelayMs = histogram.max / 1e6;
    assert.ok(
      p50DelayMs < 100,
      `expected low median event loop delay, got p50=${p50DelayMs.toFixed(2)}ms max=${maxDelayMs.toFixed(2)}ms (ticks=${ticks}, maxTickGap=${maxTickGapMs.toFixed(2)}ms)`,
    );
  });

  // Sanity check exported constants match sync baseline
  assert.equal(GIT_DIFF_TIMEOUT_MS, 5000);
  assert.equal(GIT_DIFF_MAX_BYTES, 32768);
});
