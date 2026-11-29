import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test, type TestContext } from "node:test";
import { hookBinPath } from "../setup/auto/state.js";
import { disposeSharedFakeHook, installFakeHook, removeTreeWithRetry } from "./shell-env-fixture.js";

const entry = join(process.cwd(), "dist", "index.js");
const windows = process.platform === "win32";

after(disposeSharedFakeHook);

function fixture(t: TestContext) {
  const cwd = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-wrap-")));
  t.after(() => removeTreeWithRetry(cwd));
  const home = join(cwd, "rocky home");
  const env = { ...process.env, ROCKY_HOME: home, ROCKY_AGENT_SESSION: "old-session" };
  function run(args: readonly string[], input?: string) {
    return spawnSync(process.execPath, [entry, "wrap", ...args], {
      cwd, env, input, encoding: "utf8", timeout: 15_000,
    });
  }
  function runPty(driver: string, child: string, ...args: string[]) {
    const result = spawnSync("python3", ["-c", driver, process.execPath, entry, child, ...args], {
      cwd, env, encoding: "utf8", timeout: 15_000,
    });
    if ((result.error as NodeJS.ErrnoException | undefined)?.code === "ENOENT") {
      t.skip("Python 3 is needed to allocate a POSIX PTY");
      return undefined;
    }
    assert.ifError(result.error);
    return result;
  }
  return { cwd, env, home, run, runPty };
}

function installDeskStub(cwd: string, home: string): void {
  if (windows) {
    installFakeHook(home);
  } else {
    const bin = hookBinPath(home, process.platform);
    mkdirSync(join(home, "bin"), { recursive: true });
    const node = process.execPath.replaceAll("'", "'\"'\"'");
    writeFileSync(bin, `#!/bin/sh\nexec '${node}' "$@"\n`, { mode: 0o755 });
  }
  writeFileSync(join(cwd, "desk-hook"), `
    const fs = require("node:fs");
    const payload = JSON.parse(fs.readFileSync(0, "utf8"));
    fs.appendFileSync("events.jsonl", JSON.stringify({ argv: process.argv.slice(2), payload }) + "\\n");
    process.stdout.write("hook stdout");
    process.stderr.write("hook stderr");
    process.exitCode = 8;
  `);
}

test("wrap shows help and rejects invalid arguments on stderr", (t) => {
  const { run } = fixture(t);
  const help = run(["--help"]);
  assert.equal(help.status, 0, help.stderr);
  assert.equal(help.stdout, "");
  assert.match(help.stderr, /^rocky: Launch an agent in a Rocky session\./);
  for (const args of [[], ["node"], ["--"], ["--", ""], ["--harness", "--", "node"],
    ["--harness", "invalid name", "--", "node"], ["--harness", "one", "--harness", "two", "--", "node"]]) {
    const result = run(args);
    assert.equal(result.status, 2, result.stderr);
    assert.equal(result.stdout, "");
    assert.match(result.stderr, /^rocky: /);
    assert.match(result.stderr, /usage: rocky wrap \[--harness <name>\] -- <cmd> \[args\.\.\.\]/);
  }
});

test("wrap preserves streams, argv and exit code with Desk absent", (t) => {
  const { run } = fixture(t);
  const args = ["--harness", "", "two words", 'a"b', "& echo literal"];
  const input = "input from stdin\n";
  const child = `
    process.stdout.write(JSON.stringify({ args: process.argv.slice(1), input: require("node:fs").readFileSync(0, "utf8") }));
    process.stderr.write("child stderr\\n");
    process.exitCode = 42;
  `;
  const result = run(["--", process.execPath, "-e", child, "--", ...args], input);
  assert.equal(result.status, 42, result.stderr);
  assert.deepEqual(JSON.parse(result.stdout), { args, input });
  assert.equal(result.stderr, "child stderr\n");
});

for (const harness of ["generic", "custom-agent"]) {
  test(`wrap sends ordered ${harness} Desk events with the child's session ID and cwd`, (t) => {
    const { cwd, home, run } = fixture(t);
    installDeskStub(cwd, home);
    const child = `
      const start = JSON.parse(require("node:fs").readFileSync("events.jsonl", "utf8").trim());
      if (start.payload.session_id !== process.env.ROCKY_AGENT_SESSION) process.exit(1);
      process.stdout.write(process.env.ROCKY_AGENT_SESSION);
      process.exitCode = 17;
    `;
    const options = harness === "generic" ? [] : ["--harness", harness];
    const result = run([...options, "--", process.execPath, "-e", child]);
    assert.equal(result.status, 17, result.stderr);
    assert.equal(result.stderr, "");
    const session_id = result.stdout;
    assert.match(session_id, /^[0-9a-f-]{36}$/);
    const events = readFileSync(join(cwd, "events.jsonl"), "utf8").trim().split("\n").map((line) => JSON.parse(line));
    assert.deepEqual(events, ["SessionStart", "Stop"].map((hook_event_name) => ({
      argv: [harness],
      payload: { hook_event_name, session_id, cwd },
    })));
  });
}

test("wrap sends Stop after a signal-derived exit", { skip: windows }, (t) => {
  const { cwd, home, run } = fixture(t);
  installDeskStub(cwd, home);
  const result = run(["--", process.execPath, "-e", 'process.kill(process.pid, "SIGINT")']);
  assert.equal(result.status, 130, result.stderr);
  assert.equal(result.stdout, "");
  assert.equal(result.stderr, "");
  const events = readFileSync(join(cwd, "events.jsonl"), "utf8").trim().split("\n").map((line) => JSON.parse(line));
  assert.deepEqual(events.map((event) => [event.argv[0], event.payload.hook_event_name]), [
    ["generic", "SessionStart"], ["generic", "Stop"],
  ]);
});

test("wrap relays SIGINT sent to its PID and sends one Stop event", { skip: windows }, async (t) => {
  const { cwd, env, home } = fixture(t);
  installDeskStub(cwd, home);
  const child = 'setTimeout(() => process.exit(91), 8_000); process.stdout.write("ready\\n");';
  // A terminal test runner can share its controlling terminal even with redirected stdio.
  const wrapper = spawn(process.execPath, [entry, "wrap", "--", process.execPath, "-e", child], {
    cwd, env, detached: true, stdio: ["ignore", "pipe", "inherit"], timeout: 15_000, killSignal: "SIGKILL",
  });
  const interruptAfterReady = async (): Promise<void> => {
    const [ready] = await once(wrapper.stdout, "data", { signal: AbortSignal.timeout(10_000) });
    assert.equal(String(ready), "ready\n");
    assert.equal(wrapper.kill("SIGINT"), true);
  };
  const [exit] = await Promise.all([once(wrapper, "close"), interruptAfterReady()]);
  assert.deepEqual(exit, [130, null]);
  const events = readFileSync(join(cwd, "events.jsonl"), "utf8").trim().split("\n").map((line) => JSON.parse(line));
  assert.deepEqual(events.map(({ payload }) => payload.hook_event_name), ["SessionStart", "Stop"]);
});

test("Ctrl-C during the Desk SessionStart hook exits 130 before spawning the command", { skip: windows }, (t) => {
  const { cwd, home, runPty } = fixture(t);
  installDeskStub(cwd, home);
  writeFileSync(join(cwd, "desk-hook"), `
    const fs = require("node:fs");
    const payload = JSON.parse(fs.readFileSync(0, "utf8"));
    fs.appendFileSync("events.jsonl", JSON.stringify(payload) + "\\n");
    if (payload.hook_event_name === "SessionStart") {
      process.once("SIGINT", () => setTimeout(() => process.exit(0), 100));
      fs.writeFileSync("hook-ready", "");
      setInterval(() => {}, 1000);
    }
  `);
  const child = 'require("node:fs").writeFileSync("wrapped-child-started", "");';
  const driver = String.raw`
import os, pty, select, signal, sys, time

node, entry, child = sys.argv[1:]
wrapper, terminal = pty.fork()
if wrapper == 0:
    assert os.tcgetpgrp(0) == os.getpgrp()
    os.execv(node, [node, entry, "wrap", "--", node, "-e", child])
try:
    deadline = time.monotonic() + 8
    while not os.path.exists("hook-ready"):
        assert time.monotonic() < deadline, "SessionStart hook did not become ready"
        time.sleep(0.01)
    os.write(terminal, b"\x03")
    exit_deadline = time.monotonic() + 8
    status = None
    while True:
        pid, st = os.waitpid(wrapper, os.WNOHANG)
        if pid == wrapper:
            status = st
            break
        assert time.monotonic() < exit_deadline, "Wrapper did not exit after Ctrl-C"
        if select.select([terminal], [], [], 0.02)[0]:
            try:
                os.read(terminal, 4096)
            except OSError:
                pass
    wrapper = 0
    assert os.WIFEXITED(status), f"Wrapper ended with wait status {status}"
    sys.exit(os.WEXITSTATUS(status))
finally:
    if wrapper:
        try:
            os.killpg(wrapper, signal.SIGKILL)
        except ProcessLookupError:
            pass
        os.waitpid(wrapper, 0)
    os.close(terminal)
  `;
  const result = runPty(driver, child);
  if (result === undefined) return;
  assert.equal(result.status, 130, result.stderr);
  assert.equal(existsSync(join(cwd, "wrapped-child-started")), false);
  const events = readFileSync(join(cwd, "events.jsonl"), "utf8").trim().split("\n").map((line) => JSON.parse(line));
  assert.deepEqual(events.map((event) => event.hook_event_name), ["SessionStart", "Stop"]);
});

for (const stdin of ["terminal", "null"]) {
  const stdinLabel = stdin === "terminal" ? "terminal stdin" : "stdin redirected from /dev/null";
  test(`one Ctrl-C in a foreground PTY delivers one SIGINT with ${stdinLabel}`, { skip: windows }, (t) => {
    const { runPty } = fixture(t);
    const child = `
      if (Boolean(process.stdin.isTTY) !== ${stdin === "terminal"}) process.exit(91);
      let interrupts = 0;
      process.on("SIGINT", () => {
        interrupts++;
        process.stdout.write("interrupt\\n");
      });
      process.once("SIGTERM", () => {
        process.stdout.write("SIGINT count: " + interrupts + "\\nfinished\\n", () => process.exit(0));
      });
      setTimeout(() => process.exit(92), 10_000);
      process.stdout.write("ready\\n");
    `;
    const driver = String.raw`
import os, pty, select, signal, sys, time

node, entry, child, stdin = sys.argv[1:]
wrapper, terminal = pty.fork()
if wrapper == 0:
    assert os.tcgetpgrp(0) == os.getpgrp()
    if stdin == "null":
        with open(os.devnull, "rb") as devnull:
            os.dup2(devnull.fileno(), 0)
    os.execv(node, [node, entry, "wrap", "--", node, "-e", child])

def read_until(marker):
    output = b""
    deadline = time.monotonic() + 8
    while marker not in output:
        if not select.select([terminal], [], [], max(0, deadline - time.monotonic()))[0]:
            raise RuntimeError(f"Waiting for {marker!r}, saw {output!r}")
        output = (output + os.read(terminal, 4096)).replace(b"\r\n", b"\n")
    return output

try:
    read_until(b"ready\n")
    # Let the child receive the terminal signal before the wrapper handles its copy.
    os.kill(wrapper, signal.SIGSTOP)
    assert os.WSTOPSIG(os.waitpid(wrapper, os.WUNTRACED)[1]) == signal.SIGSTOP
    os.write(terminal, b"\x03")
    read_until(b"interrupt\n")
    os.kill(wrapper, signal.SIGCONT)
    # The child reports its count when the wrapper relays this shutdown signal.
    os.kill(wrapper, signal.SIGTERM)
    sys.stdout.buffer.write(read_until(b"\nfinished\n"))
    status = os.waitpid(wrapper, 0)[1]
    wrapper = 0
    assert os.WIFEXITED(status), f"Wrapper ended with wait status {status}"
    sys.exit(os.WEXITSTATUS(status))
finally:
    if wrapper:
        try:
            os.killpg(wrapper, signal.SIGKILL)
        except ProcessLookupError:
            pass
        os.waitpid(wrapper, 0)
    os.close(terminal)
    `;
    const result = runPty(driver, child, stdin);
    if (result === undefined) return;
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout, "SIGINT count: 1\nfinished\n");
  });
}

test("wrap relays direct SIGINT with PTY stdin in a session without a controlling terminal", { skip: windows }, (t) => {
  const { cwd, home, runPty } = fixture(t);
  installDeskStub(cwd, home);
  const child = `
    if (!process.stdin.isTTY) process.exit(91);
    setTimeout(() => process.exit(92), 5_000);
    process.stdout.write("ready\\n");
  `;
  const driver = String.raw`
import os, pty, select, signal, subprocess, sys

node, entry, child = sys.argv[1:]
master, slave = pty.openpty()
wrapper = subprocess.Popen([node, entry, "wrap", "--", node, "-e", child],
    stdin=slave, stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True)
os.close(slave)
try:
    assert select.select([wrapper.stdout], [], [], 8)[0], "Wrapped child did not become ready"
    assert wrapper.stdout.readline() == b"ready\n", "Wrapped child requires PTY stdin"
    wrapper.send_signal(signal.SIGINT)
    output, error = wrapper.communicate(timeout=8)
    sys.stdout.buffer.write(output)
    sys.stderr.buffer.write(error)
    sys.exit(wrapper.returncode)
finally:
    if wrapper.poll() is None:
        os.killpg(wrapper.pid, signal.SIGKILL)
        wrapper.wait()
    os.close(master)
  `;
  const result = runPty(driver, child);
  if (result === undefined) return;
  assert.equal(result.status, 130, result.stderr);
  const events = readFileSync(join(cwd, "events.jsonl"), "utf8").trim().split("\n").map((line) => JSON.parse(line));
  assert.deepEqual(events.map(({ payload }) => payload.hook_event_name), ["SessionStart", "Stop"]);
});

for (const [harness, vendor] of [["custom-agent", "generic"], ["codex", "codex"]]) {
  test(`wrap persists ${vendor} attribution when rocky run fails under ${harness}`, (t) => {
    const { home, run } = fixture(t);
    const result = run(["--harness", harness, "--", process.execPath, entry, "run", "exit 19"]);
    assert.equal(result.status, 19, result.stderr);
    const failure = readFileSync(join(home, "memory.jsonl"), "utf8").trim().split("\n")
      .map((line) => JSON.parse(line)).find((record) => record.kind === "failure");
    assert.ok(failure);
    assert.equal(failure.agent.vendor, vendor);
    assert.match(failure.agent.session, /^[0-9a-f-]{36}$/);
  });
}

test("wrap fails open when the Desk hook cannot spawn or times out", (t) => {
  const { cwd, home, run } = fixture(t);
  mkdirSync(join(home, "bin"), { recursive: true });
  writeFileSync(hookBinPath(home, process.platform), "invalid executable");
  const args = ["--", process.execPath, "-e", 'process.stdout.write("started"); process.exitCode = 5'];
  const broken = run(args);
  assert.equal(broken.status, 5, broken.stderr);
  assert.equal(broken.stdout, "started");
  assert.equal(broken.stderr, "");

  const timeoutHome = join(home, "timeout");
  installDeskStub(cwd, timeoutHome);
  writeFileSync(join(cwd, "desk-hook"), "setInterval(() => {}, 1000);");
  const timedOut = spawnSync(process.execPath, [entry, "wrap", ...args], {
    cwd, env: { ...process.env, ROCKY_HOME: timeoutHome }, encoding: "utf8", timeout: 15_000,
  });
  assert.equal(timedOut.status, 5, timedOut.stderr);
  assert.equal(timedOut.stdout, "started");
  assert.equal(timedOut.stderr, "");
});

test("wrap reports a missing wrapped executable", (t) => {
  const { cwd, run } = fixture(t);
  const result = run(["--", join(cwd, "missing-executable")]);
  assert.equal(result.status, 127, result.stderr);
  assert.equal(result.stdout, "");
  assert.match(result.stderr, /^rocky: Could not start the wrapped command\./);
});
