import { test } from "node:test";
import assert from "node:assert/strict";
import { request } from "node:http";
import { createServer, type Server } from "node:http";
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { execFileSync } from "node:child_process";

import { startGui, type GuiHandle } from "../gui/server.js";
import { publicSettings, readSettings, writeSettings } from "../gui/settings.js";
import { __setTestAllowedByokOrigins } from "../ai/byok-endpoint.js";
import { defaultDiffIo } from "../core/compare-data.js";

/**
 * Every test gets its own ROCKY_HOME and its own repo root, so nothing here
 * reads or writes the developer's real memory.
 */
function hermetic(): { home: string; root: string } {
  const home = mkdtempSync(join(tmpdir(), "rocky-gui-home-"));
  const root = mkdtempSync(join(tmpdir(), "rocky-gui-root-"));
  process.env.ROCKY_HOME = home;
  return { home, root };
}

function seedMemory(home: string, records: unknown[]): void {
  writeFileSync(join(home, "memory.jsonl"), records.map((r) => JSON.stringify(r)).join("\n") + "\n");
}

/** Raw client, because fetch() silently drops a hand-set Host header. */
function rawGet(
  port: number,
  path: string,
  headers: Record<string, string>,
): Promise<{ status: number; body: string }> {
  return new Promise((done) => {
    const call = request({ host: "127.0.0.1", port, path, headers }, (res) => {
      let body = "";
      res.on("data", (c) => { body += c; });
      res.on("end", () => done({ status: res.statusCode ?? 0, body }));
    });
    call.end();
  });
}

async function withGui(root: string, run: (h: GuiHandle) => Promise<void>): Promise<void> {
  const handle = await startGui({ port: 0, root });
  try {
    await run(handle);
  } finally {
    await handle.close();
  }
}

const json = async (h: GuiHandle, path: string, init: RequestInit = {}): Promise<any> => {
  const res = await fetch(`http://127.0.0.1:${h.port}${path}`, {
    ...init,
    headers: { "X-Rocky-Token": h.token, "Content-Type": "application/json", ...(init.headers ?? {}) },
  });
  return { status: res.status, body: await res.json().catch(() => null) };
};

test("GUI shell and home respond without waiting for slow historical Git reads", async (t) => {
  const previousHome = process.env.ROCKY_HOME;
  const { home, root } = hermetic();
  t.after(() => {
    if (previousHome === undefined) delete process.env.ROCKY_HOME;
    else process.env.ROCKY_HOME = previousHome;
    for (const dir of [home, root]) rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  });
  mkdirSync(join(root, ".git"));
  writeFileSync(join(root, "heard.ts"), "const heard = true;\n");
  seedMemory(home, [{
    kind: "explain", id: "slow-history", v: 1, ts: Date.now(), cwd: root,
    path: "heard.ts", source: "agent:test", code: "const heard = true;",
    business: "remember why this file exists", snippet: "const heard = true;",
  }]);
  // Model a slow external Git read, not a slow HTTP server.
  const gate = new Int32Array(new SharedArrayBuffer(4));
  t.mock.method(defaultDiffIo, "lsFiles", () => {
    Atomics.wait(gate, 0, 0, 6000);
    return ["heard.ts"];
  });

  const started = performance.now();
  await withGui(root, async (h) => {
    const shell = await rawGet(h.port, "/", { Host: `127.0.0.1:${h.port}` });
    assert.equal(shell.status, 200);
    const home = await json(h, "/api/home");
    assert.equal(home.status, 200);
    assert.equal(home.body.total, 1);
  });
  assert.ok(performance.now() - started < 5000, "unrequested historical diffs must not hold up GUI startup");
});

test("api refuses a request with no token and with the wrong token", async () => {
  const { root } = hermetic();
  await withGui(root, async (h) => {
    const none = await rawGet(h.port, "/api/home", { Host: `127.0.0.1:${h.port}` });
    assert.equal(none.status, 403);
    const wrong = await rawGet(h.port, "/api/home", {
      Host: `127.0.0.1:${h.port}`,
      "X-Rocky-Token": "0".repeat(32),
    });
    assert.equal(wrong.status, 403);
  });
});

test("api refuses a foreign Host, which is how dns rebinding arrives", async () => {
  const { root } = hermetic();
  await withGui(root, async (h) => {
    const rebind = await rawGet(h.port, "/api/home", {
      Host: "evil.test",
      "X-Rocky-Token": h.token,
    });
    assert.equal(rebind.status, 403);

    for (const host of [`127.0.0.1:${h.port}`, `localhost:${h.port}`]) {
      const good = await rawGet(h.port, "/api/home", { Host: host, "X-Rocky-Token": h.token });
      assert.equal(good.status, 200);
    }
  });
});

test("a path outside the launch repo is refused, not read", async () => {
  const { root } = hermetic();
  await withGui(root, async (h) => {
    const escape = await json(h, `/api/file?path=${encodeURIComponent("../../../../etc/passwd")}`);
    assert.equal(escape.status, 403);
  });
});

test("a file memory names outside the launch repo still reads", async () => {
  const { home, root } = hermetic();
  // memory records files from every cwd, so a file can live outside the tree
  // rocky was launched in; the dash lists it either way and must read it too
  const outside = mkdtempSync(join(tmpdir(), "rocky-gui-outside-"));
  const target = join(outside, "heard.ts");
  writeFileSync(target, "const heard = true;\n");
  const named = target.replace(/\\/g, "/");
  seedMemory(home, [{
    kind: "explain",
    id: "e1",
    v: 1,
    ts: Date.now(),
    cwd: outside,
    path: named,
    source: "agent:test",
    code: "const heard = true;",
    business: "a recorded file reads wherever it lives",
    snippet: "const heard = true;",
  }]);

  await withGui(root, async (h) => {
    const heard = await json(h, `/api/file?path=${encodeURIComponent(named)}`);
    assert.equal(heard.status, 200);
    // the trailing newline splits into a final empty line, as on disk
    assert.deepEqual(heard.body.lines, ["const heard = true;", ""]);
  });
});

test("file reads stop at the line cap and disclose that they were cut", async () => {
  const { root } = hermetic();
  writeFileSync(join(root, "long.ts"), Array.from({ length: 2500 }, (_, i) => `const l${i} = ${i};`).join("\n"));
  writeFileSync(join(root, "short.ts"), "const a = 1;\nconst b = 2;\n");

  await withGui(root, async (h) => {
    const long = await json(h, "/api/file?path=long.ts");
    assert.equal(long.body.lines.length, 2000);
    assert.equal(long.body.truncated, true);

    const short = await json(h, "/api/file?path=short.ts");
    assert.equal(short.body.truncated, false);

    const gone = await json(h, "/api/file?path=nothing-here.ts");
    assert.equal(gone.body.missing, true);
  });
});

test("a windows path in the wrong case still reaches its file", { skip: process.platform !== "win32" }, async () => {
  const { root } = hermetic();
  writeFileSync(join(root, "cased.ts"), "const a = 1;\n");
  await withGui(root, async (h) => {
    // memory canonicalises paths to lower case; the file must still be found
    const lowered = join(root, "cased.ts").toLowerCase();
    const answer = await json(h, `/api/file?path=${encodeURIComponent(lowered)}`);
    assert.equal(answer.status, 200);
    assert.equal(answer.body.missing, undefined, "a lower-cased repo path must not read as missing");
    assert.deepEqual(answer.body.lines, ["const a = 1;", ""]);
  });
});

test("teach answers with the witness card when a why was recorded", async () => {
  const { home, root } = hermetic();
  // the recorded code line and the selected snippet must share enough tokens
  // to clear the teach similarity threshold, the same as in real use
  const snippet = "const cap = readCap(path, bytes);";
  writeFileSync(join(root, "save.ts"), `${snippet}\nreturn cap;\n`);
  seedMemory(home, [{
    kind: "explain",
    id: "e1",
    v: 1,
    ts: Date.now() - 3_600_000,
    cwd: root,
    path: "save.ts",
    source: "agent:claude-code",
    code: snippet,
    business: "a partial read must never be reported as complete",
    snippet,
  }]);

  await withGui(root, async (h) => {
    const card = await json(h, "/api/teach", {
      method: "POST",
      body: JSON.stringify({ path: "save.ts", start: 1, end: 2 }),
    });
    assert.equal(card.status, 200);
    assert.ok(
      String(card.body?.header ?? "").startsWith("Witnessed:"),
      `expected a witness header, got ${JSON.stringify(card.body)}`,
    );
  });
});

test("teach never claims a witness it does not have", async () => {
  const { root } = hermetic();
  writeFileSync(join(root, "plain.ts"), "const a = 1;\n");
  await withGui(root, async (h) => {
    const card = await json(h, "/api/teach", {
      method: "POST",
      body: JSON.stringify({ path: "plain.ts", start: 1, end: 1 }),
    });
    assert.equal(card.status, 200);
    const header = String(card.body?.header ?? "");
    assert.ok(header === "" || !header.startsWith("Witnessed:"));
  });
});

test("teach with expand: 1 on single line inside function returns expanded function span", async () => {
  const { root } = hermetic();
  const fnCode = [
    "function calculateTotal(a: number, b: number) {",
    "  const sum = a + b;",
    "  return sum * 2;",
    "}",
  ].join("\n");
  writeFileSync(join(root, "calc.ts"), fnCode + "\n");

  await withGui(root, async (h) => {
    const card = await json(h, "/api/teach", {
      method: "POST",
      body: JSON.stringify({ path: "calc.ts", start: 2, end: 2, expand: 1 }),
    });
    assert.equal(card.status, 200);
    assert.ok(card.body);
    assert.ok(card.body.expanded, "response must contain expanded");
    assert.equal(card.body.expanded.why, "function");
    assert.equal(card.body.expanded.start, 1);
    assert.equal(card.body.expanded.end, 4);
    assert.ok(card.body.expanded.start < card.body.expanded.end);
  });
});

test("teach with expand: 1 when start !== end does not expand", async () => {
  const { root } = hermetic();
  const fnCode = [
    "function calculateTotal(a: number, b: number) {",
    "  const sum = a + b;",
    "  return sum * 2;",
    "}",
  ].join("\n");
  writeFileSync(join(root, "calc.ts"), fnCode + "\n");

  await withGui(root, async (h) => {
    const card = await json(h, "/api/teach", {
      method: "POST",
      body: JSON.stringify({ path: "calc.ts", start: 2, end: 3, expand: 1 }),
    });
    assert.equal(card.status, 200);
    assert.ok(card.body);
    assert.equal(card.body.expanded, undefined);
  });
});

test("teach with expand: 1 and commit diff expands to hunk", async () => {
  const { root } = hermetic();
  execFileSync("git", ["init"], { cwd: root, stdio: "ignore" });
  execFileSync("git", ["config", "user.email", "t@t.t"], { cwd: root, stdio: "ignore" });
  execFileSync("git", ["config", "user.name", "t"], { cwd: root, stdio: "ignore" });

  const text1 = Array.from({ length: 15 }, (_, i) => `line ${i + 1}`).join("\n") + "\n";
  writeFileSync(join(root, "file.ts"), text1);
  execFileSync("git", ["add", "."], { cwd: root, stdio: "ignore" });
  execFileSync("git", ["commit", "-m", "initial"], { cwd: root, stdio: "ignore" });

  const text2 = Array.from({ length: 15 }, (_, i) => (i === 4 ? "await saveItem();" : `line ${i + 1}`)).join("\n") + "\n";
  writeFileSync(join(root, "file.ts"), text2);
  execFileSync("git", ["add", "."], { cwd: root, stdio: "ignore" });
  execFileSync("git", ["commit", "-m", "update line 5"], { cwd: root, stdio: "ignore" });
  const sha = execFileSync("git", ["rev-parse", "HEAD"], { cwd: root, encoding: "utf8" }).trim();

  await withGui(root, async (h) => {
    const card = await json(h, "/api/teach", {
      method: "POST",
      body: JSON.stringify({ path: "file.ts", start: 5, end: 5, expand: 1, commit: sha }),
    });
    assert.equal(card.status, 200);
    assert.ok(card.body);
    assert.ok(card.body.expanded, "response must contain expanded hunk");
    assert.equal(card.body.expanded.why, "hunk");
  });
});

test("teach with expand: 1 on witness hit includes expanded without altering witness lookup", async () => {
  const { home, root } = hermetic();
  const fnCode = [
    "function calculateTotal(a: number, b: number) {",
    "  const sum = a + b;",
    "  return sum * 2;",
    "}",
  ].join("\n");
  writeFileSync(join(root, "calc.ts"), fnCode + "\n");
  seedMemory(home, [{
    kind: "explain",
    id: "e-fn",
    v: 1,
    ts: Date.now() - 1000,
    cwd: root,
    path: "calc.ts",
    source: "agent:test",
    code: "const sum = a + b;",
    business: "sum of numbers",
    snippet: "const sum = a + b;",
  }]);

  await withGui(root, async (h) => {
    const card = await json(h, "/api/teach", {
      method: "POST",
      body: JSON.stringify({ path: "calc.ts", start: 2, end: 2, expand: 1 }),
    });
    assert.equal(card.status, 200);
    assert.ok(card.body);
    assert.ok(String(card.body.header ?? "").startsWith("Witnessed:"));
    assert.ok(card.body.expanded, "witness card must contain expanded");
    assert.equal(card.body.expanded.why, "function");
    assert.equal(card.body.expanded.start, 1);
    assert.equal(card.body.expanded.end, 4);
  });
});

test("the shell and its assets are served, and unknown routes are not", async () => {
  const { root } = hermetic();
  await withGui(root, async (h) => {
    for (const path of ["/", "/?v=dash", "/assets/app.css", "/assets/app.js"]) {
      const res = await rawGet(h.port, path, { Host: `127.0.0.1:${h.port}` });
      assert.equal(res.status, 200, `${path} should serve without a token`);
    }
    const missing = await rawGet(h.port, "/dash", { Host: `127.0.0.1:${h.port}` });
    assert.equal(missing.status, 404, "there is one route, so /dash does not exist");
  });
});

test("the served page reaches no host outside this machine", async () => {
  const { root } = hermetic();
  await withGui(root, async (h) => {
    for (const path of ["/", "/assets/app.css", "/assets/app.js"]) {
      const res = await rawGet(h.port, path, { Host: `127.0.0.1:${h.port}` });
      const external = res.body.match(/https?:\/\/(?!127\.0\.0\.1|localhost)[^\s"'`)]+/g) ?? [];
      const fetched = external.filter((url) =>
        // an xml namespace is an identifier, never a request
        !url.startsWith("http://www.w3.org/") &&
        // provider defaults are strings the user edits, never something fetched
        !url.includes("api.openai.com") && !url.includes("api.anthropic.com"));
      assert.deepEqual(fetched, [], `${path} references ${fetched.join(", ")}`);
    }
  });
});

test("settings hand back everything except the key", async () => {
  const { root } = hermetic();
  await withGui(root, async (h) => {
    const before = await json(h, "/api/settings");
    assert.equal(before.body.hasKey, false);

    await json(h, "/api/settings", {
      method: "POST",
      body: JSON.stringify({ provider: "openai", endpoint: "https://api.openai.com/v1/chat/completions", model: "m", key: "sk-secret" }),
    });

    const after = await json(h, "/api/settings");
    assert.equal(after.body.hasKey, true);
    assert.ok(!JSON.stringify(after.body).includes("sk-secret"), "the key must never travel to the page");
  });
});

test("settings report english as the teach language on a fresh home and keep a stored id", async () => {
  const { root } = hermetic();
  await withGui(root, async (h) => {
    const fresh = await json(h, "/api/settings");
    assert.equal(fresh.body.lang, "en");

    writeSettings({ lang: "id" });
    const stored = await json(h, "/api/settings");
    assert.equal(stored.body.lang, "id");
  });
});

test("saving one field leaves the stored key alone", () => {
  const { home } = hermetic();
  writeSettings({ provider: "openai", endpoint: "https://api.openai.com/v1/chat/completions", model: "m", key: "sk-keep" });
  writeSettings({ model: "other" });
  assert.equal(readSettings().key, "sk-keep");
  assert.equal(readSettings().model, "other");
  assert.equal(publicSettings(readSettings()).hasKey, true);
  assert.ok(!readFileSync(join(home, "gui.json"), "utf8").includes('"hasKey"'));
});

test("an empty key is an explicit erase", () => {
  hermetic();
  writeSettings({ endpoint: "https://api.openai.com/v1/chat/completions", model: "m", key: "sk-gone" });
  writeSettings({ key: "" });
  assert.equal(readSettings().key, "");
  assert.equal(publicSettings(readSettings()).hasKey, false);
});

test("ask refuses before a key is stored", async () => {
  const { root } = hermetic();
  await withGui(root, async (h) => {
    const answer = await json(h, "/api/ask", { method: "POST", body: JSON.stringify({ prompt: "why" }) });
    assert.equal(answer.status, 400);
  });
});

test("the ask rides the english spec when the settings say en", async () => {
  const { root } = hermetic();
  let seen = "";
  const provider: Server = createServer(async (req, res) => {
    let raw = "";
    for await (const chunk of req) raw += chunk;
    seen = JSON.parse(raw).messages[0].content;
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ choices: [{ message: { content: "ok" } }] }));
  });
  await new Promise<void>((up) => provider.listen(0, "127.0.0.1", () => up()));
  const providerPort = (provider.address() as { port: number }).port;

  try {
    __setTestAllowedByokOrigins([`http://127.0.0.1:${providerPort}`]);
    await withGui(root, async (h) => {
      await json(h, "/api/settings", {
        method: "POST",
        body: JSON.stringify({
          provider: "openai",
          endpoint: `http://127.0.0.1:${providerPort}/v1/chat/completions`,
          model: "m",
          key: "sk-test",
          lang: "en",
        }),
      });

      const answer = await json(h, "/api/ask", { method: "POST", body: JSON.stringify({ prompt: "why" }) });
      assert.equal(answer.status, 200);
      assert.ok(seen.includes("Output language: English."), "the english spec did not ride the ask");
      assert.ok(!seen.includes("Output language: Indonesian."), "the wrong spec rode the ask");
    });
  } finally {
    __setTestAllowedByokOrigins(undefined);
    await new Promise<void>((down) => provider.close(() => down()));
  }
});

test("the ask digs the file and its imports before forwarding", async () => {
  const { root } = hermetic();
  writeFileSync(join(root, "b.ts"), 'export const MARKER_B = "found-in-b";\nconst token = "ghp_DDDDDDDDEEEEEEEEFFFFFFFFGGGGGGGG1111";\n');
  writeFileSync(join(root, "a.ts"), 'import { MARKER_B } from "./b.js";\nconsole.log(MARKER_B);\n');

  let seen = "";
  const provider: Server = createServer(async (req, res) => {
    let raw = "";
    for await (const chunk of req) raw += chunk;
    seen = JSON.parse(raw).messages[0].content;
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ choices: [{ message: { content: "ok" } }] }));
  });
  await new Promise<void>((up) => provider.listen(0, "127.0.0.1", () => up()));
  const providerPort = (provider.address() as { port: number }).port;

  try {
    __setTestAllowedByokOrigins([`http://127.0.0.1:${providerPort}`]);
    await withGui(root, async (h) => {
      await json(h, "/api/settings", {
        method: "POST",
        body: JSON.stringify({
          provider: "openai",
          endpoint: `http://127.0.0.1:${providerPort}/v1/chat/completions`,
          model: "m",
          key: "sk-test",
        }),
      });

      const answer = await json(h, "/api/ask", {
        method: "POST",
        body: JSON.stringify({ prompt: "why", path: "a.ts", start: 1, end: 2 }),
      });
      assert.equal(answer.status, 200);
      assert.ok(seen.includes("=== file a.ts (whole, 3 lines) ==="), "the file itself did not ride the ask");
      assert.ok(seen.includes("=== definition MARKER_B"), "the used symbol's definition did not ride the ask");
      assert.ok(seen.includes("found-in-b"), "the imported neighbour did not ride the ask");
      assert.ok(!seen.includes("ghp_DDDDDDDDEEEEEEEEFFFFFFFFGGGGGGGG1111"), "a neighbour's secret reached the provider");
    });
  } finally {
    __setTestAllowedByokOrigins(undefined);
    await new Promise<void>((down) => provider.close(() => down()));
  }
});

test("the ask digs a php neighbour through psr-4", async () => {
  const { root } = hermetic();
  mkdirSync(join(root, "app", "Http", "Controllers"), { recursive: true });
  mkdirSync(join(root, "app", "Services"), { recursive: true });
  writeFileSync(join(root, "composer.json"), JSON.stringify({ autoload: { "psr-4": { "App\\": "app/" } } }));
  writeFileSync(
    join(root, "app", "Http", "Controllers", "A.php"),
    ["<?php", "namespace App\\Http\\Controllers;", "use App\\Services\\B;", "class A {", "    public function handle() {", "        $b = new B();", "        $b->close();", "    }", "}", ""].join("\n"),
  );
  writeFileSync(
    join(root, "app", "Services", "B.php"),
    ["<?php", "namespace App\\Services;", "class B {", "    public function close() {", "        // marker-in-b-close", "    }", "}", ""].join("\n"),
  );

  let seen = "";
  const provider: Server = createServer(async (req, res) => {
    let raw = "";
    for await (const chunk of req) raw += chunk;
    seen = JSON.parse(raw).messages[0].content;
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ choices: [{ message: { content: "ok" } }] }));
  });
  await new Promise<void>((up) => provider.listen(0, "127.0.0.1", () => up()));
  const providerPort = (provider.address() as { port: number }).port;

  try {
    __setTestAllowedByokOrigins([`http://127.0.0.1:${providerPort}`]);
    await withGui(root, async (h) => {
      await json(h, "/api/settings", {
        method: "POST",
        body: JSON.stringify({
          provider: "openai",
          endpoint: `http://127.0.0.1:${providerPort}/v1/chat/completions`,
          model: "m",
          key: "sk-test",
        }),
      });

      const answer = await json(h, "/api/ask", {
        method: "POST",
        body: JSON.stringify({ prompt: "why", path: "app/Http/Controllers/A.php", start: 6, end: 7 }),
      });
      assert.equal(answer.status, 200);
      assert.ok(seen.includes("=== definition B (app/Services/B.php"), "the psr-4 neighbour class did not ride the ask");
      assert.ok(seen.includes("marker-in-b-close"), "the neighbour method did not ride the ask");
    });
  } finally {
    __setTestAllowedByokOrigins(undefined);
    await new Promise<void>((down) => provider.close(() => down()));
  }
});

test("the prompt is redacted before it leaves the machine", async () => {
  const { root } = hermetic();
  let seen = "";
  const provider: Server = createServer(async (req, res) => {
    let raw = "";
    for await (const chunk of req) raw += chunk;
    seen = JSON.parse(raw).messages[0].content;
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ choices: [{ message: { content: "ok" } }] }));
  });
  await new Promise<void>((up) => provider.listen(0, "127.0.0.1", () => up()));
  const providerPort = (provider.address() as { port: number }).port;

  try {
    __setTestAllowedByokOrigins([`http://127.0.0.1:${providerPort}`]);
    await withGui(root, async (h) => {
      await json(h, "/api/settings", {
        method: "POST",
        body: JSON.stringify({
          provider: "openai",
          endpoint: `http://127.0.0.1:${providerPort}/v1/chat/completions`,
          model: "deepseek-v4-flash",
          key: "sk-test",
        }),
      });

      const answer = await json(h, "/api/ask", {
        method: "POST",
        body: JSON.stringify({ prompt: 'const token = "ghp_AAAABBBBCCCCDDDDEEEEFFFFGGGGHHHH1234";' }),
      });
      assert.equal(answer.status, 200);
      assert.ok(!seen.includes("ghp_AAAABBBBCCCCDDDDEEEEFFFFGGGGHHHH1234"), "the secret reached the provider");
      // the whole spec rides with every ask, so editing the file edits the investigator
      assert.ok(seen.includes("Teach investigator"), "the teach spec did not reach the provider");
      assert.ok(seen.includes("HARD STOP"), "the teach spec did not reach the provider whole");
    });
  } finally {
    __setTestAllowedByokOrigins(undefined);
    await new Promise<void>((down) => provider.close(() => down()));
  }
});

test("bundles groups one commit across files and bundle shows its diff", async () => {
  const { home, root } = hermetic();
  execFileSync("git", ["init"], { cwd: root, stdio: "ignore" });
  execFileSync("git", ["config", "user.email", "t@t.t"], { cwd: root, stdio: "ignore" });
  execFileSync("git", ["config", "user.name", "t"], { cwd: root, stdio: "ignore" });
  writeFileSync(join(root, "a.ts"), "const a = 1;\n");
  writeFileSync(join(root, "b.ts"), "const b = 2;\n");
  execFileSync("git", ["add", "."], { cwd: root, stdio: "ignore" });
  execFileSync("git", ["commit", "-m", "add a and b"], { cwd: root, stdio: "ignore" });
  const sha = execFileSync("git", ["rev-parse", "HEAD"], { cwd: root, encoding: "utf8" }).trim();

  seedMemory(home, [
    {
      kind: "explain",
      id: "e1",
      v: 1,
      ts: Date.now() - 1000,
      cwd: root,
      path: "a.ts",
      source: "agent:test",
      head: sha,
      code: "const a = 1;",
      business: "file a",
      snippet: "const a = 1;",
    },
    {
      kind: "explain",
      id: "e2",
      v: 1,
      ts: Date.now(),
      cwd: root,
      path: "b.ts",
      source: "agent:test",
      head: sha,
      code: "const b = 2;",
      business: "file b",
      snippet: "const b = 2;",
    },
  ]);

  await withGui(root, async (h) => {
    // 1. GET /api/bundles
    const res = await json(h, "/api/bundles");
    assert.equal(res.status, 200);
    assert.ok(Array.isArray(res.body?.bundles));
    assert.equal(typeof res.body?.unattributed, "number");
    assert.equal(res.body.bundles.length, 1);
    const bundle = res.body.bundles[0];
    assert.equal(bundle.commit, sha.slice(0, 7));
    assert.equal(bundle.witnessCount, 2);
    assert.equal(bundle.files.length, 2);

    // 2. GET /api/bundles with filter q=a.ts
    const filteredQ = await json(h, "/api/bundles?q=a.ts");
    assert.equal(filteredQ.status, 200);
    assert.equal(filteredQ.body.bundles.length, 1);
    assert.equal(filteredQ.body.bundles[0].files.length, 1);
    assert.ok(filteredQ.body.bundles[0].files[0].path.endsWith("a.ts"));

    // 3. GET /api/bundles with non-matching repo
    const filteredRepo = await json(h, "/api/bundles?repo=nonexistent-repo");
    assert.equal(filteredRepo.status, 200);
    assert.equal(filteredRepo.body.bundles.length, 0);

    // 4. GET /api/bundle?commit=--help (invalid sha)
    const bad = await json(h, "/api/bundle?commit=--help");
    assert.equal(bad.status, 400);
    assert.equal(bad.body?.error, "A commit sha is required.");

    // 5. GET /api/bundle (missing commit)
    const missing = await json(h, "/api/bundle");
    assert.equal(missing.status, 400);
    assert.equal(missing.body?.error, "A commit sha is required.");

    // 6. GET /api/bundle?commit=<nonexistent-sha>
    const nonExistent = await json(h, "/api/bundle?commit=0123456789abcdef");
    assert.equal(nonExistent.status, 200);
    assert.equal(nonExistent.body, null);

    // 7. GET /api/bundle?commit=<real-sha>
    const fullBundle = await json(h, `/api/bundle?commit=${sha}`);
    assert.equal(fullBundle.status, 200);
    assert.equal(fullBundle.body.commit, sha.slice(0, 7));
    assert.equal(fullBundle.body.total, 2);
    assert.equal(fullBundle.body.truncated, false);
    assert.ok(Array.isArray(fullBundle.body.files));
    assert.equal(fullBundle.body.files.length, 2);
    const paths = fullBundle.body.files.map((f: { path: string }) => f.path);
    assert.ok(paths.includes("a.ts"));
    assert.ok(paths.includes("b.ts"));
  });
});

test("refer resolves symbol definition and references with redacted text", async () => {
  const { home, root } = hermetic();
  const mainTs = [
    'import { helper } from "./helper.js";',
    "const result = helper(42);",
  ].join("\n");
  const helperTs = [
    "export function helper(x: number): number {",
    "  return x + 1;",
    "}",
  ].join("\n");
  writeFileSync(join(root, "main.ts"), mainTs);
  writeFileSync(join(root, "helper.ts"), helperTs);

  seedMemory(home, [
    {
      kind: "explain",
      id: "e1",
      v: 1,
      ts: Date.now() - 1000,
      cwd: root,
      path: "main.ts",
      source: "agent:test",
      code: "const result = helper(42);",
      business: "helper call in main",
      snippet: "const result = helper(42);",
      excerpt: "helper(42)",
    },
    {
      kind: "explain",
      id: "e2",
      v: 1,
      ts: Date.now(),
      cwd: root,
      path: "caller.ts",
      source: "agent:test",
      code: "const testCall = helper(100); // AKIA1234567890123456",
      business: "helper call in caller",
      snippet: "const testCall = helper(100);",
    },
  ]);

  await withGui(root, async (h) => {
    // 1. Missing path -> 400
    const missing = await json(h, "/api/refer");
    assert.equal(missing.status, 400);

    // 2. Forbidden path -> 403
    const forbidden = await json(h, `/api/refer?path=${encodeURIComponent("../outside.ts")}`);
    assert.equal(forbidden.status, 403);

    // 3. Missing file -> 200 null
    const missingFile = await json(h, "/api/refer?path=does-not-exist.ts");
    assert.equal(missingFile.status, 200);
    assert.equal(missingFile.body, null);

    // 4. Valid path with line resolving helper -> 200 with symbol, definition, references
    const res = await json(h, "/api/refer?path=main.ts&line=2");
    assert.equal(res.status, 200);
    assert.ok(res.body !== null);
    assert.equal(res.body.symbol, "helper");
    assert.ok(res.body.definition !== null);
    assert.equal(res.body.definition.path, "helper.ts");
    assert.equal(res.body.definition.line, 1);
    assert.ok(Array.isArray(res.body.references));
    assert.ok(res.body.references.length > 0);
    assert.ok(res.body.references.some((r: any) => r.path.endsWith("caller.ts")));
    assert.ok(!res.body.references.some((r: any) => r.text.includes("AKIA1234567890123456")));
    assert.ok(res.body.references.some((r: any) => r.text.includes("[redacted aws access key]")));

    // 5. Query with explicit symbol parameter
    const resWithSym = await json(h, "/api/refer?path=main.ts&line=1&symbol=helper");
    assert.equal(resWithSym.status, 200);
    assert.equal(resWithSym.body.symbol, "helper");
    assert.ok(resWithSym.body.definition !== null);

    // 6. Query with unknown symbol
    const unknownSym = await json(h, "/api/refer?path=main.ts&line=1&symbol=nonexistent");
    assert.equal(unknownSym.status, 200);
    assert.equal(unknownSym.body.symbol, "nonexistent");
    assert.equal(unknownSym.body.definition, null);
    assert.deepEqual(unknownSym.body.references, []);
  });
});

test("home says what could not be used instead of coverage full", async () => {
  const { home, root } = hermetic();
  const record = JSON.stringify({
    kind: "failure", id: "home-failure-one", ts: Date.now() - 1000, cwd: "/private/one", cmd: "npm run build",
    exitCode: 1, fingerprint: "a1b2c3d4e5f60718", signature: ["npm run build"], excerpt: "plain excerpt",
  });
  await withGui(root, async (h) => {
    writeFileSync(join(home, "memory.jsonl"), `${record}\n`);
    const whole = await json(h, "/api/home");
    assert.equal(whole.status, 200);
    assert.equal(whole.body.coverageLine, "coverage full");
    assert.equal(whole.body.coverage.truncated, false);

    // a line that is not JSON: every other line is parsed, yet the read is not whole
    writeFileSync(join(home, "memory.jsonl"), `${record}\nthis line is not json\n`);
    const partial = await json(h, "/api/home");
    assert.equal(partial.status, 200);
    assert.equal(partial.body.total, 1);
    assert.equal(partial.body.coverageLine, "memory coverage incomplete: 1 line could not be used.");
    assert.equal(partial.body.coverage.truncated, true);
  });
});

test("GUI endpoints reject symlinks escaping the repo and enforce READ_CAP_BYTES on /api/teach", async (t) => {
  const previousHome = process.env.ROCKY_HOME;
  const home = mkdtempSync(join(tmpdir(), "rocky-gui-sym-home-"));
  const parent = mkdtempSync(join(tmpdir(), "rocky-gui-sym-parent-"));
  const root = join(parent, "repo");
  process.env.ROCKY_HOME = home;
  t.after(() => {
    if (previousHome === undefined) delete process.env.ROCKY_HOME;
    else process.env.ROCKY_HOME = previousHome;
    for (const dir of [home, parent]) rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  });

  mkdirSync(join(root, "src"), { recursive: true });
  const outsideCanary = join(parent, "outside-canary.txt");
  const outsideImport = join(parent, "outside-import.ts");
  writeFileSync(outsideCanary, "OUTSIDE_FILE_CANARY_SECRET\n");
  writeFileSync(outsideImport, "export function canaryHelper() {\n  return 'OUTSIDE_IMPORT_CANARY_SECRET';\n}\n");
  writeFileSync(
    join(root, "src", "entry.ts"),
    'import { canaryHelper } from "./link-import.js";\nexport const out = canaryHelper();\n',
  );
  writeFileSync(join(root, "src", "huge.ts"), "a".repeat(2 * 1024 * 1024 + 64));

  try {
    symlinkSync(outsideCanary, join(root, "src", "link.ts"), "file");
    symlinkSync(outsideImport, join(root, "src", "link-import.ts"), "file");
  } catch (error) {
    if (process.platform === "win32" && (error as NodeJS.ErrnoException).code === "EPERM") {
      t.skip("symlinks require elevated privileges on this Windows host");
      return;
    }
    throw error;
  }

  // Witnessed path swapped for a symlink after recording must not leak target content.
  const swappedPath = join(parent, "witnessed-swapped.ts");
  symlinkSync(outsideCanary, swappedPath, "file");
  seedMemory(home, [{
    kind: "explain",
    id: "w-swap",
    v: 1,
    ts: Date.now(),
    cwd: parent,
    path: swappedPath.replace(/\\/g, "/"),
    source: "agent:test",
    code: "const ok = 1;",
    business: "witnessed entry",
    snippet: "const ok = 1;",
  }]);

  await withGui(root, async (h) => {
    const fileRes = await json(h, "/api/file?path=src/link.ts");
    assert.ok(fileRes.status === 403 || fileRes.body?.missing === true);
    assert.ok(!JSON.stringify(fileRes.body).includes("OUTSIDE_FILE_CANARY_SECRET"));

    const swappedRes = await json(h, `/api/file?path=${encodeURIComponent(swappedPath.replace(/\\/g, "/"))}`);
    assert.equal(swappedRes.status, 200);
    assert.equal(swappedRes.body.missing, true);
    assert.deepEqual(swappedRes.body.lines, []);
    assert.ok(!JSON.stringify(swappedRes.body).includes("OUTSIDE_FILE_CANARY_SECRET"));

    const referRes = await json(h, "/api/refer?path=src/entry.ts&line=2&symbol=canaryHelper");
    assert.equal(referRes.status, 200);
    assert.equal(referRes.body.definition, null);
    assert.ok(!JSON.stringify(referRes.body).includes("OUTSIDE_IMPORT_CANARY_SECRET"));

    const teachLink = await json(h, "/api/teach", {
      method: "POST",
      body: JSON.stringify({ path: "src/link.ts", start: 1, end: 1 }),
    });
    assert.equal(teachLink.status, 403);
    assert.ok(!JSON.stringify(teachLink.body).includes("OUTSIDE_FILE_CANARY_SECRET"));

    const teachHuge = await json(h, "/api/teach", {
      method: "POST",
      body: JSON.stringify({ path: "src/huge.ts", start: 1, end: 1 }),
    });
    assert.equal(teachHuge.status, 200);
    assert.equal(teachHuge.body, null);
  });
});

test("POST /api/ask redacts secrets in referenceTrace fields and provider reply text", async () => {
  const { root } = hermetic();
  mkdirSync(join(root, "src"), { recursive: true });
  mkdirSync(join(root, "tests"), { recursive: true });

  const selSecret = "ghp_AAAABBBBCCCCDDDDEEEEFFFFGGGGHHHH1111";
  const commentSecret = "AKIA1234567890ABCDEF";
  const encSecret = "glpat-enclosingtoken1234";
  const defSecret = "ghp_BBBBCCCCDDDDEEEEFFFFGGGGHHHHIIII2222";
  const jsdocSecret = "glpat-jsdoctoken5678";
  const testSecret = "AKIA0987654321FEDCBA";
  const gitSecret = "glpat-gitsubject9012";
  const replySecret = "ghp_CCCCDDDDEEEEFFFFGGGGHHHHIIIIJJJJ3333";

  const allSecrets = [
    selSecret,
    commentSecret,
    encSecret,
    defSecret,
    jsdocSecret,
    testSecret,
    gitSecret,
    replySecret,
  ];

  writeFileSync(
    join(root, "src", "config.ts"),
    [
      "/**",
      ` * Config loader with ${jsdocSecret}`,
      " */",
      "export function readSecretConfig(key: string): string {",
      `  const backup = "${defSecret}";`,
      "  return key || backup;",
      "}",
    ].join("\n"),
  );

  writeFileSync(
    join(root, "src", "sample.ts"),
    [
      'import { readSecretConfig } from "./config.js";',
      "export function loadConfig(): string {",
      `  const fallback = "${encSecret}";`,
      `  // Uses ${commentSecret} during bootstrap`,
      `  const key = "${selSecret}";`,
      "  return readSecretConfig(key || fallback);",
      "}",
    ].join("\n"),
  );

  writeFileSync(
    join(root, "tests", "sample.test.ts"),
    [
      'import { loadConfig } from "../src/sample.js";',
      `const testKey = "${testSecret}";`,
      "export function checkLoadConfig() {",
      "  return loadConfig() + testKey;",
      "}",
    ].join("\n"),
  );

  execFileSync("git", ["init"], { cwd: root, stdio: "ignore" });
  execFileSync("git", ["config", "user.email", "t@t.t"], { cwd: root, stdio: "ignore" });
  execFileSync("git", ["config", "user.name", "t"], { cwd: root, stdio: "ignore" });
  execFileSync("git", ["add", "."], { cwd: root, stdio: "ignore" });
  execFileSync("git", ["commit", "-m", `add loadConfig ${gitSecret}`], { cwd: root, stdio: "ignore" });

  const provider: Server = createServer(async (req, res) => {
    for await (const _chunk of req) {
      // drain
    }
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify({
      choices: [{
        message: {
          content: `loadConfig reads ${replySecret} and ${commentSecret} and ${encSecret}`,
        },
      }],
    }));
  });
  await new Promise<void>((up) => provider.listen(0, "127.0.0.1", () => up()));
  const providerPort = (provider.address() as { port: number }).port;

  try {
    __setTestAllowedByokOrigins([`http://127.0.0.1:${providerPort}`]);
    await withGui(root, async (h) => {
      await json(h, "/api/settings", {
        method: "POST",
        body: JSON.stringify({
          provider: "openai",
          endpoint: `http://127.0.0.1:${providerPort}/v1/chat/completions`,
          model: "m",
          key: "sk-test",
        }),
      });

      const answer = await json(h, "/api/ask", {
        method: "POST",
        body: JSON.stringify({ prompt: "Explain loadConfig", path: "src/sample.ts", start: 5, end: 6 }),
      });

      assert.equal(answer.status, 200);
      const data = answer.body;
      assert.ok(typeof data.text === "string");
      assert.ok(data.referenceTrace !== undefined);
      assert.ok(data.referenceTrace.enclosing !== undefined);
      assert.ok(data.referenceTrace.nodes.some((n: any) => n.symbol === "readSecretConfig" && typeof n.jsdoc === "string"));
      assert.ok(data.referenceTrace.comments.length > 0);
      assert.ok(data.referenceTrace.tests.length > 0);
      assert.ok(data.referenceTrace.git !== undefined);

      const serialized = JSON.stringify(data);
      for (const secret of allSecrets) {
        assert.ok(!serialized.includes(secret), `unredacted secret leaked in /api/ask response: ${secret}`);
      }
      assert.ok(data.text.includes("[redacted github token]"));
      assert.ok(data.referenceTrace.selection.snippet.includes("[redacted github token]"));
      assert.ok(data.referenceTrace.enclosing.snippet.includes("[redacted gitlab token]"));
      assert.ok(data.referenceTrace.comments.some((c: string) => c.includes("[redacted aws access key]")));
      assert.ok(data.referenceTrace.tests.some((t: any) => t.snippet.includes("[redacted aws access key]")));
      assert.ok(data.referenceTrace.git.subject.includes("[redacted gitlab token]"));
    });
  } finally {
    __setTestAllowedByokOrigins(undefined);
    await new Promise<void>((down) => provider.close(() => down()));
  }
});
