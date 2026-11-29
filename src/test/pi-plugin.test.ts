import assert from "node:assert/strict";
import childProcess, { spawnSync } from "node:child_process";
import { EventEmitter } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test, { type TestContext } from "node:test";
import { setImmediate } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import ts from "typescript";
import { hostEventsPath } from "../listening/store-paths.js";
import { piAgentDir } from "../setup/harness-pi.js";
import { renderPiPlugin } from "../setup/pi-plugin.js";

const entry = fileURLToPath(new URL("../index.js", import.meta.url));
const ids = ["pi", "omp"] as const;

function isolated(t: TestContext): string {
  const home = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-pi-plugin-")));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  return home;
}

test("OMP resolves PI_CONFIG_DIR under home and honors direct agent and OMP root overrides", (t) => {
  const home = isolated(t);
  const env: NodeJS.ProcessEnv = { PI_CONFIG_DIR: ".custom" };
  assert.equal(piAgentDir("omp", { env, home }), join(home, ".custom", "agent"));
  env.PI_CODING_AGENT_DIR = join(home, "agent-override");
  assert.equal(piAgentDir("omp", { env, home }), env.PI_CODING_AGENT_DIR);
  env.OMP_HOME = join(home, "omp-override");
  assert.equal(piAgentDir("omp", { env, home }), join(env.OMP_HOME, "agent"));
});

test("explicit Pi MCP setup refuses a PI_AGENT_DIR outside home", (t) => {
  const root = isolated(t);
  const home = join(root, "home");
  const agent = join(root, "external");
  mkdirSync(home);
  mkdirSync(agent);
  writeFileSync(join(agent, "settings.json"), '{"packages":["npm:pi-mcp-adapter"]}');
  const mcp = join(agent, "mcp.json");
  const original = '{"mcpServers":{"other":{"command":"other"}}}';
  writeFileSync(mcp, original);
  const result = spawnSync(process.execPath, [entry, "setup", "--harness", "pi", "--mcp", "--yes"], {
    cwd: home, encoding: "utf8", timeout: 20_000,
    env: { ...process.env, HOME: home, USERPROFILE: home, ROCKY_HOME: join(home, ".rocky"), PI_AGENT_DIR: agent },
  });
  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /Pi MCP config path refused.*outside-home/u);
  assert.equal(readFileSync(mcp, "utf8"), original);
});

for (const id of ids) {
  test("explicit " + id + " setup checks, updates, and protects the extension", (t) => {
    const home = isolated(t);
    const rockyHome = join(home, "rocky-home");
    const override = join(home, "custom");
    const agent = id === "pi" ? override : join(override, "agent");
    const target = join(agent, "extensions", "rocky.ts");
    const mcp = join(agent, "mcp.json");
    mkdirSync(agent, { recursive: true });
    const pathKey = Object.keys(process.env).find((key) => key.toUpperCase() === "PATH") ?? "PATH";
    const run = (...args: string[]) => spawnSync(process.execPath, [entry, "setup", "--harness", id, ...args], {
      cwd: home, encoding: "utf8", timeout: 20_000,
      env: {
        ...process.env, HOME: home, USERPROFILE: home, ROCKY_HOME: rockyHome, [pathKey]: home,
        [id === "pi" ? "PI_AGENT_DIR" : "OMP_HOME"]: override,
      },
    });
    const checked = (...args: string[]) => {
      const result = run(...args);
      assert.equal(result.status, 0, result.stderr);
      return result;
    };
    checked("--yes");
    const first = readFileSync(target, "utf8");
    assert.match(first, /Managed by Rocky setup/u);
    assert.equal(existsSync(mcp), false);
    assert.match(checked("--check").stderr, /plugin ok at/u);

    if (id === "pi") {
      writeFileSync(join(agent, "settings.json"), '{ "packages": ["npm:pi-mcp-adapter"] }');
      writeFileSync(mcp, '{\n  // preserve this comment\n  "settings": {},\n  "mcpServers": { "other": { "command": "other" } }\n}\n');
    }
    const desk = join(rockyHome, "bin", process.platform === "win32" ? "rocky-hook.exe" : "rocky-hook");
    mkdirSync(join(rockyHome, "bin"));
    writeFileSync(desk, "");
    checked("--yes");
    const updated = readFileSync(target, "utf8");
    assert.notEqual(updated, first, "a newly installed Desk binary changes the managed plugin");
    if (id === "pi") {
      const registered = readFileSync(mcp, "utf8");
      assert.match(registered, /preserve this comment/u);
      assert.match(registered, /"other": \{ "command": "other" \}/u);
      assert.match(registered, /"rocky"/u);
    }
    const edited = updated + "\n// local edit\n";
    writeFileSync(target, edited);
    assert.match(run("--check").stderr, /edited or is unmanaged/u);
    assert.match(run("--yes").stderr, /edited or is unmanaged/u);
    const removal = run("--remove", "--yes");
    assert.equal(removal.status, 1);
    assert.match(removal.stderr, /edited and needs manual removal/u);
    assert.ok(removal.stderr.includes(target));
    assert.equal(readFileSync(target, "utf8"), edited);
    writeFileSync(target, updated);
    checked("--remove", "--yes");
    assert.equal(existsSync(target), false);
    if (id === "pi") assert.doesNotMatch(readFileSync(mcp, "utf8"), /"rocky"/u);
  });

  test(id + " CLI lanes require host consent for the allowlisted Listening record", (t) => {
    const home = isolated(t);
    const sessionId = "local_session";
    const payload = {
      eventName: "PreToolUse", sessionId, toolName: "bash", cwd: home, command: "rocky-plugin-test",
      filePath: "PRIVATE_FILE", fileRel: "PRIVATE_FILE", repoRoot: home, summaryRef: "PRIVATE_SUMMARY",
      prompt: "PRIVATE_PROMPT", args: ["PRIVATE_ARGS"], response: "PRIVATE_RESPONSE",
      transcript: "PRIVATE_TRANSCRIPT", thinking: "PRIVATE_THINKING",
    };
    const call = (action: string, data: object, consent: string) => {
      const result = spawnSync(process.execPath, [entry, "hook", action, id], {
        cwd: home, env: { ...process.env, ROCKY_HOME: home, ROCKY_LISTEN_HOSTS: consent },
        input: JSON.stringify(data), encoding: "utf8", timeout: 10_000,
      });
      assert.equal(result.status, 0, result.stderr);
      assert.equal(result.stdout, "");
    };
    const listening = hostEventsPath(id, home);
    call("listen-event", payload, ids.filter((host) => host !== id).join(","));
    call("listen-event", { ...payload, eventName: "unknown" }, id);
    assert.equal(existsSync(listening), false);
    call("listen-event", payload, id);
    call("agent-event", payload, "");
    const memory = join(home, "memory.jsonl");
    assert.equal(existsSync(memory), false);
    call("agent-event", {
      ...payload, eventName: "PostToolUseFailure", command: 'rocky run "npm test"', exitCode: 7,
    }, id);
    assert.equal(existsSync(memory), false);
    call("agent-event", {
      ...payload, eventName: "PostToolUseFailure", toolUseId: "bash_1", exitCode: 7, errorHead: "Error: test failed",
    }, id);
    const logged = readFileSync(listening, "utf8");
    assert.doesNotMatch(logged, /PRIVATE_|direct|wrote_version|rocky-plugin-test/);
    for (const record of logged.trim().split("\n").map((line) => JSON.parse(line))) {
      assert.equal(record.harnessId, id);
      assert.deepEqual(record.refs, { session: sessionId });
    }
    const failure = JSON.parse(readFileSync(memory, "utf8").trim());
    assert.equal(failure.exitCode, 7);
    assert.deepEqual(failure.agent, { vendor: id, session: sessionId, toolUseId: "bash_1" });
  });
}

test("the shared extension asynchronously forwards lifecycle and tool events to Desk or CLI", async (t) => {
  const home = isolated(t);
  const desk = join(home, "rocky-hook");
  const previousHosts = process.env.ROCKY_LISTEN_HOSTS;
  const original = childProcess.spawn;
  t.after(() => {
    childProcess.spawn = original;
    syncBuiltinESMExports();
    if (previousHosts === undefined) delete process.env.ROCKY_LISTEN_HOSTS;
    else process.env.ROCKY_LISTEN_HOSTS = previousHosts;
  });
  process.env.ROCKY_LISTEN_HOSTS = "pi";
  const sent: Array<{ argv: string[]; data: Record<string, unknown> }> = [];
  let deskAvailable = true;
  let finishPre: (() => void) | undefined;
  childProcess.spawn = ((command: string, argv: string[], options: childProcess.SpawnOptions) => {
    assert.equal(options.shell, undefined);
    assert.equal(options.env?.ROCKY_HOME, home);
    const unavailable = command === desk && !deskAvailable;
    const child = Object.assign(new EventEmitter(), {
      stdin: Object.assign(new EventEmitter(), {
        end(bytes: string) {
          const data = JSON.parse(bytes);
          if (!unavailable) sent.push({ argv, data });
          const finish = () => unavailable ? child.emit("error", new Error("ENOENT")) : child.emit("close", 0);
          if (!unavailable && data.eventName === "PreToolUse" && data.toolUseId === "edit_1") {
            finishPre = finish;
          } else queueMicrotask(finish);
        },
      }),
    });
    return child;
  }) as unknown as typeof childProcess.spawn;
  syncBuiltinESMExports();

  for (const id of ids) {
    const plugin = ts.transpileModule(renderPiPlugin(id, {
      rockyHome: home, paths: { nodePath: process.execPath, entryPath: entry, deskHookBin: desk },
    }), { compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 } }).outputText;
    const { default: initialize } = await import("data:text/javascript;base64," + Buffer.from(plugin).toString("base64"));
    const hooks = new Map<string, (event: object, ctx: object) => unknown>();
    initialize({ on: (name: string, handler: (event: object, ctx: object) => unknown) => hooks.set(name, handler) });
    const ctx = { cwd: home, sessionManager: { getSessionId: () => "ses_1" } };
    const send = (name: string, event: object = {}) => assert.equal(hooks.get(name)?.(event, ctx), undefined);
    const edit = { toolName: "edit", toolCallId: "edit_1", input: { path: "file.ts", content: "PRIVATE_EDIT" } };
    const bash = { toolName: "bash", toolCallId: "bash_1", input: { command: "npm test", cwd: "subdir" } };
    deskAvailable = id === "pi";
    send("session_start");
    send("turn_start", { prompt: "PRIVATE_PROMPT" });
    send("tool_call", edit);
    send("tool_result", { ...edit, isError: false });
    hooks.get("session_start")?.({}, { ...ctx, sessionManager: { getSessionId: () => "ses_other" } });
    send("tool_call", bash);
    send("tool_result", { ...bash, isError: true, details: { exitCode: 8 }, content: [{ type: "text", text: "Error: failed" }] });
    send("turn_end", { message: { stopReason: "error", content: "PRIVATE_MODEL" } });
    assert.equal(sent.length, 0, "extension returns before spawning");
    await setImmediate();
    assert.ok(finishPre, "the first child is running");
    assert.ok(sent.some(({ data }) => data.sessionId === "ses_other"), "an unrelated session can deliver");
    assert.deepEqual(sent.filter(({ data }) => data.toolUseId === "edit_1").map(({ data }) => data.eventName), ["PreToolUse"]);
    finishPre();
    finishPre = undefined;
    const shutdown = hooks.get("session_shutdown")?.({}, ctx);
    await shutdown;
    await setImmediate();
    const captured = sent.filter(({ argv, data }) => data.sessionId === "ses_1"
      && (argv[1] === id || argv[2] === "agent-event")).map(({ data }) => data);
    assert.deepEqual(captured.map(({ eventName }) => eventName), [
      "SessionStart", "UserPromptSubmit", "PreToolUse", "PostToolUse", "PreToolUse", "PostToolUseFailure", "StopFailure", "SessionEnd",
    ]);
    assert.equal(new Set(captured.slice(1, -1).map(({ turnId }) => turnId)).size, 1);
    assert.equal(typeof captured[1].turnId, "string");
    assert.equal(captured[2].filePath, undefined);
    assert.equal(captured[3].filePath, join(home, "file.ts"));
    assert.equal(captured[5].cwd, join(home, "subdir"));
    assert.equal(captured[5].exitCode, 8);
    assert.doesNotMatch(JSON.stringify(sent), /PRIVATE_/u);
    const listening = sent.filter(({ argv, data }) => argv[2] === "listen-event" && data.sessionId === "ses_1");
    assert.equal(listening.length, id === "pi" ? captured.length : 0);
    assert.doesNotMatch(JSON.stringify(listening), /command|filePath|errorHead|cwd/u);
    sent.length = 0;
  }
});
