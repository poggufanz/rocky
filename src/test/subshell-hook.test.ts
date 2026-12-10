import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { chmodSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const asset = join(here, "..", "shell", "subshell-hook.sh");

const hasBash = (() => {
  if (process.platform === "win32") return false;
  try {
    return spawnSync("bash", ["--version"], { stdio: "ignore", timeout: 5000 }).status === 0;
  } catch {
    return false;
  }
})();

test("asset exists and double-source is a no-op without recursion", { skip: !hasBash }, () => {
  assert.equal(existsSync(asset), true);
  const script = "source \"$1\"; source \"$1\"; echo \"guard=${__ROCKY_SUBSHELL:-unset}\"";
  const out = execFileSync("bash", ["-c", script, "probe", asset], { encoding: "utf8", timeout: 10000 });
  assert.match(out, /guard=1/);
});

test("asset text never writes stdout, streams over stdin without here-strings, and documents the bypass", () => {
  const text = readFileSync(asset, "utf8");
  assert.match(text, /__ROCKY_SUBSHELL/);
  assert.match(text, /trap - EXIT/);
  assert.match(text, /printf\s+["']%s["']\s+"\$__rocky_cmd"\s*\|\s*rocky _hookfail --stdin/);
  assert.equal(text.includes("<<<"), false, "subshell hook must not use here-strings");
  assert.match(text, /env -u BASH_ENV/);
});

test("BASH_ENV failure streams command via stdin and passes zero command text in argv", { skip: !hasBash }, (t) => {
  const root = mkdtempSync(join(tmpdir(), "rocky-subshell-stdin-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const binDir = join(root, "bin");
  const logFile = join(root, "capture.json");
  const helper = join(root, "capture.cjs");
  const fakeRocky = join(binDir, "rocky");
  const secretCmd = "curl -H 'Authorization: Bearer subshell_secret_9876543210' https://example.test";

  spawnSync("mkdir", ["-p", binDir]);
  writeFileSync(
    helper,
    [
      'const fs = require("node:fs");',
      'const stdin = fs.readFileSync(0, "utf8");',
      `fs.writeFileSync(${JSON.stringify(logFile)}, JSON.stringify({ argv: process.argv.slice(2), stdin }), "utf8");`,
      "",
    ].join("\n"),
    "utf8",
  );
  writeFileSync(
    fakeRocky,
    [
      "#!/usr/bin/env sh",
      `exec ${JSON.stringify(process.execPath)} ${JSON.stringify(helper)} "$@"`,
      "",
    ].join("\n"),
    "utf8",
  );
  chmodSync(fakeRocky, 0o755);

  const subshellEnv: NodeJS.ProcessEnv = {
    ...process.env,
    BASH_ENV: asset,
    ROCKY_SUBSHELL_CMD: secretCmd,
    PATH: `${binDir}:${process.env.PATH ?? ""}`,
  };
  delete subshellEnv.SSH_CLIENT;
  delete subshellEnv.SSH_CONNECTION;
  const probe = spawnSync("bash", ["-c", "exit 3"], {
    cwd: root,
    encoding: "utf8",
    timeout: 15000,
    stdio: ["ignore", "pipe", "pipe"],
    env: subshellEnv,
  });
  assert.equal(probe.status, 3);
  assert.equal(probe.stdout, "");

  let captured: { argv: string[]; stdin: string } | undefined;
  for (let attempt = 0; attempt < 40; attempt += 1) {
    if (existsSync(logFile)) {
      try {
        captured = JSON.parse(readFileSync(logFile, "utf8")) as { argv: string[]; stdin: string };
        break;
      } catch {
        // writer still flushing
      }
    }
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 50);
  }
  assert.ok(captured, "fake rocky should have been invoked by subshell EXIT trap");
  assert.deepEqual(captured.argv.slice(0, 3), ["_hookfail", "--stdin", "3"]);
  assert.equal(captured.argv.some((arg) => arg.includes("subshell_secret_9876543210")), false, "raw command must not appear in argv");
  assert.equal(captured.stdin, secretCmd);
});
