import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { createServer, type IncomingHttpHeaders, type IncomingMessage, type ServerResponse } from "node:http";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");

type MeterProxy = { url: string; close: () => Promise<void> };
const meter = await import(pathToFileURL(join(repoRoot, "scripts", "eval", "meter-proxy.mjs")).href) as {
  createMeterProxy: (options: { targetBaseUrl: string; logPath: string; host?: string; port?: number }) => Promise<MeterProxy>;
  createMeter: (contentType: string) => { feed: (chunk: Buffer) => void; finish: () => Record<string, unknown> };
  MAX_PARSE_BYTES: number;
};
const proxyScript = join(repoRoot, "scripts", "eval", "meter-proxy.mjs");
const CLI_TIMEOUT_MS = 15_000; // anti-hang guard only

const PROMPT_SECRET = "SECRET-PROMPT-7f3a";
const COMPLETION_SECRET = "SECRET-COMPLETION-9b2c";
const LOG_KEYS = [
  "cacheReadTokens", "cacheWriteTokens", "durationMs", "inputTokens", "model",
  "outputTokens", "responseBytes", "status", "ts",
];

type Received = { method?: string; url?: string; headers: IncomingHttpHeaders; body: string };
type Upstream = { status: number; contentType: string; chunks: string[] };

async function listen(server: ReturnType<typeof createServer>): Promise<string> {
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
}

async function viaProxy(
  upstream: Upstream,
  send: { path: string; headers?: Record<string, string> },
): Promise<{ status: number; body: string; received: Received; logText: string; upstreamHost: string }> {
  const dir = mkdtempSync(join(tmpdir(), "rocky-meter-"));
  const logPath = join(dir, "meter.jsonl");
  const received: Received = { headers: {}, body: "" };
  const server = createServer((req: IncomingMessage, res: ServerResponse) => {
    const parts: Buffer[] = [];
    req.on("data", (chunk: Buffer) => parts.push(chunk));
    req.on("end", () => {
      received.method = req.method;
      received.url = req.url;
      received.headers = req.headers;
      received.body = Buffer.concat(parts).toString("utf8");
      res.writeHead(upstream.status, { "content-type": upstream.contentType });
      for (const chunk of upstream.chunks) res.write(chunk);
      res.end();
    });
  });
  const upstreamUrl = await listen(server);
  const proxy = await meter.createMeterProxy({ targetBaseUrl: `${upstreamUrl}/base`, logPath });
  try {
    const response = await fetch(`${proxy.url}${send.path}`, {
      method: "POST",
      headers: { "content-type": "application/json", ...send.headers },
      body: JSON.stringify({ messages: [{ role: "user", content: PROMPT_SECRET }] }),
    });
    const body = await response.text();
    const logText = readFileSync(logPath, "utf8");
    return { status: response.status, body, received, logText, upstreamHost: new URL(upstreamUrl).host };
  } finally {
    await proxy.close();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    rmSync(dir, { recursive: true, force: true });
  }
}

function onlyEntry(logText: string): Record<string, unknown> {
  const lines = logText.split("\n").filter((line) => line.length > 0);
  assert.equal(lines.length, 1);
  const entry = JSON.parse(lines[0]) as Record<string, unknown>;
  assert.deepEqual(Object.keys(entry).sort(), LOG_KEYS);
  assert.ok(!Number.isNaN(Date.parse(String(entry.ts))));
  assert.equal(typeof entry.durationMs, "number");
  assert.ok((entry.durationMs as number) >= 0);
  return entry;
}

function assertNoBodies(logText: string): void {
  assert.ok(!logText.includes(PROMPT_SECRET), "prompt body leaked into the log");
  assert.ok(!logText.includes(COMPLETION_SECRET), "completion body leaked into the log");
}

function sse(events: Array<[string | null, unknown]>): string[] {
  return events.map(([event, data]) =>
    `${event === null ? "" : `event: ${event}\n`}data: ${typeof data === "string" ? data : JSON.stringify(data)}\n\n`);
}

test("Anthropic JSON is forwarded intact and only counters are logged", async () => {
  const responseBody = JSON.stringify({
    id: "msg_1",
    model: "claude-test-1",
    content: [{ type: "text", text: COMPLETION_SECRET }],
    usage: { input_tokens: 11, output_tokens: 22, cache_read_input_tokens: 33, cache_creation_input_tokens: 44 },
  });
  const result = await viaProxy(
    { status: 200, contentType: "application/json", chunks: [responseBody] },
    {
      path: "/v1/messages",
      headers: { "x-api-key": "k-1", "proxy-authorization": "Basic Zm9v", "accept-encoding": "gzip, br", te: "trailers" },
    },
  );

  assert.equal(result.status, 200);
  assert.equal(result.body, responseBody);
  assert.equal(result.received.url, "/base/v1/messages");
  assert.ok(result.received.body.includes(PROMPT_SECRET), "request body must reach upstream");
  assert.equal(result.received.headers.host, result.upstreamHost);
  assert.equal(result.received.headers["x-api-key"], "k-1");
  assert.equal(result.received.headers["proxy-authorization"], undefined);
  assert.equal(result.received.headers.te, undefined);
  assert.equal(result.received.headers["accept-encoding"], "identity");

  const entry = onlyEntry(result.logText);
  assert.equal(entry.status, 200);
  assert.equal(entry.model, "claude-test-1");
  assert.equal(entry.inputTokens, 11);
  assert.equal(entry.outputTokens, 22);
  assert.equal(entry.cacheReadTokens, 33);
  assert.equal(entry.cacheWriteTokens, 44);
  assert.equal(entry.responseBytes, Buffer.byteLength(responseBody));
  assertNoBodies(result.logText);
});

test("Anthropic SSE counters come from message_start and the final message_delta", async () => {
  const chunks = sse([
    ["message_start", {
      type: "message_start",
      message: {
        id: "msg_2", model: "claude-stream-1", content: [],
        usage: { input_tokens: 5, output_tokens: 1, cache_read_input_tokens: 700, cache_creation_input_tokens: 9 },
      },
    }],
    ["content_block_delta", { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: COMPLETION_SECRET } }],
    ["message_delta", { type: "message_delta", delta: { stop_reason: "end_turn" }, usage: { output_tokens: 61 } }],
    ["message_stop", { type: "message_stop" }],
  ]);
  // Split one event across two network writes so the line parser must reassemble it.
  const joined = chunks.join("");
  const cut = joined.indexOf("cache_read_input_tokens") + 5;
  const result = await viaProxy(
    { status: 200, contentType: "text/event-stream", chunks: [joined.slice(0, cut), joined.slice(cut)] },
    { path: "/v1/messages" },
  );

  assert.equal(result.body, joined);
  const entry = onlyEntry(result.logText);
  assert.equal(entry.model, "claude-stream-1");
  assert.equal(entry.inputTokens, 5);
  assert.equal(entry.outputTokens, 61);
  assert.equal(entry.cacheReadTokens, 700);
  assert.equal(entry.cacheWriteTokens, 9);
  assert.equal(entry.responseBytes, Buffer.byteLength(joined));
  assertNoBodies(result.logText);
});

test("OpenAI JSON counters map prompt, completion, and cached tokens", async () => {
  const responseBody = JSON.stringify({
    id: "chatcmpl-1",
    model: "gpt-test-1",
    choices: [{ index: 0, message: { role: "assistant", content: COMPLETION_SECRET } }],
    usage: { prompt_tokens: 120, completion_tokens: 30, prompt_tokens_details: { cached_tokens: 100 } },
  });
  const result = await viaProxy(
    { status: 200, contentType: "application/json; charset=utf-8", chunks: [responseBody] },
    { path: "/v1/chat/completions", headers: { authorization: "Bearer k-2" } },
  );

  assert.equal(result.body, responseBody);
  assert.equal(result.received.headers.authorization, "Bearer k-2");
  const entry = onlyEntry(result.logText);
  assert.equal(entry.model, "gpt-test-1");
  assert.equal(entry.inputTokens, 120);
  assert.equal(entry.outputTokens, 30);
  assert.equal(entry.cacheReadTokens, 100);
  assert.equal(entry.cacheWriteTokens, null);
  assertNoBodies(result.logText);
});

test("OpenAI SSE counters come from the final usage chunk", async () => {
  const chunks = sse([
    [null, { id: "c", model: "gpt-stream-1", choices: [{ index: 0, delta: { content: COMPLETION_SECRET } }], usage: null }],
    [null, { id: "c", model: "gpt-stream-1", choices: [], usage: { prompt_tokens: 40, completion_tokens: 8, prompt_tokens_details: { cached_tokens: 32 } } }],
    [null, "[DONE]"],
  ]);
  const result = await viaProxy(
    { status: 200, contentType: "text/event-stream", chunks },
    { path: "/v1/chat/completions" },
  );

  assert.equal(result.body, chunks.join(""));
  const entry = onlyEntry(result.logText);
  assert.equal(entry.model, "gpt-stream-1");
  assert.equal(entry.inputTokens, 40);
  assert.equal(entry.outputTokens, 8);
  assert.equal(entry.cacheReadTokens, 32);
  assert.equal(entry.cacheWriteTokens, null);
  assertNoBodies(result.logText);
});

test("an upstream error status is forwarded and logged with null counters", async () => {
  const responseBody = JSON.stringify({ type: "error", error: { type: "rate_limit_error", message: COMPLETION_SECRET } });
  const result = await viaProxy(
    { status: 429, contentType: "application/json", chunks: [responseBody] },
    { path: "/v1/messages" },
  );

  assert.equal(result.status, 429);
  assert.equal(result.body, responseBody);
  const entry = onlyEntry(result.logText);
  assert.equal(entry.status, 429);
  assert.equal(entry.inputTokens, null);
  assert.equal(entry.outputTokens, null);
  assertNoBodies(result.logText);
});

test("a JSON body over the parse bound is forwarded intact without being parsed", async () => {
  const filler = "x".repeat(meter.MAX_PARSE_BYTES);
  const responseBody = JSON.stringify({ model: "claude-big", content: [{ type: "text", text: filler }], usage: { input_tokens: 1, output_tokens: 2 } });
  const result = await viaProxy(
    { status: 200, contentType: "application/json", chunks: [responseBody] },
    { path: "/v1/messages" },
  );

  assert.equal(result.body.length, responseBody.length);
  assert.equal(result.body, responseBody);
  const entry = onlyEntry(result.logText);
  assert.equal(entry.responseBytes, Buffer.byteLength(responseBody));
  assert.equal(entry.model, null);
  assert.equal(entry.inputTokens, null);
  assert.ok(!result.logText.includes(filler.slice(0, 64)));
});

test("non-loopback hosts are rejected before anything listens", async () => {
  const dir = mkdtempSync(join(tmpdir(), "rocky-meter-"));
  try {
    for (const host of ["0.0.0.0", "192.168.1.5", "::", "example.com"]) {
      await assert.rejects(
        meter.createMeterProxy({ targetBaseUrl: "http://127.0.0.1:9", logPath: join(dir, "m.jsonl"), host }),
        /loopback/,
        host,
      );
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

function oversizedSseLine(): string {
  // Usage on the oversized line carries a cache-read count the follow-up event lacks,
  // so a parsed oversized line would show up as cacheReadTokens 999.
  const pad = "p".repeat(meter.MAX_PARSE_BYTES);
  return `data: ${JSON.stringify({ type: "message_start", pad, message: { model: "claude-oversized", usage: { cache_read_input_tokens: 999 } } })}\n\n`;
}
const followUpEvent = `data: ${JSON.stringify({ type: "message_delta", model: "claude-after", usage: { input_tokens: 7, output_tokens: 3 } })}\n\n`;

test("an SSE line over the parse bound is skipped when it completes in one chunk", () => {
  const sseMeter = meter.createMeter("text/event-stream");
  sseMeter.feed(Buffer.from(oversizedSseLine() + followUpEvent));
  const counters = sseMeter.finish();
  assert.equal(counters.cacheReadTokens, null);
  assert.equal(counters.inputTokens, 7);
  assert.equal(counters.outputTokens, 3);
  assert.equal(counters.model, "claude-after");
});

test("an SSE line over the parse bound is skipped when it completes in a later chunk", () => {
  const line = Buffer.from(oversizedSseLine());
  // First part stays under the bound while held; the line only crosses it in the chunk that ends it.
  const firstPart = line.subarray(0, meter.MAX_PARSE_BYTES - 16);
  const sseMeter = meter.createMeter("text/event-stream");
  sseMeter.feed(Buffer.from(firstPart));
  sseMeter.feed(Buffer.concat([line.subarray(firstPart.length), Buffer.from(followUpEvent)]));
  const counters = sseMeter.finish();
  assert.equal(counters.cacheReadTokens, null);
  assert.equal(counters.inputTokens, 7);
  assert.equal(counters.model, "claude-after");
});

function runCli(scriptPath: string, args: string[]): { status: number | null; stderr: string } {
  const result = spawnSync(process.execPath, [scriptPath, ...args], {
    cwd: repoRoot,
    encoding: "utf8",
    timeout: CLI_TIMEOUT_MS,
  });
  if (result.error) throw result.error;
  return { status: result.status, stderr: result.stderr };
}

test("the CLI runs when invoked through a relative path and rejects unknown arguments with exit 2", () => {
  const result = runCli(join("scripts", "eval", "meter-proxy.mjs"), ["--bogus", "x"]);
  assert.equal(result.status, 2);
  assert.match(result.stderr, /meter-proxy: unknown argument --bogus/);
});

test("the CLI runs when the Windows drive letter casing differs", { skip: process.platform !== "win32" }, () => {
  const flipped = proxyScript.replace(/^[A-Za-z]/, (letter) =>
    letter === letter.toLowerCase() ? letter.toUpperCase() : letter.toLowerCase());
  assert.notEqual(flipped, proxyScript);
  const result = runCli(flipped, ["--bogus", "x"]);
  assert.equal(result.status, 2);
  assert.match(result.stderr, /meter-proxy: unknown argument --bogus/);
});

test("the CLI starts listening on loopback", async () => {
  const dir = mkdtempSync(join(tmpdir(), "rocky-meter-"));
  const child = spawn(process.execPath, [
    proxyScript, "--target", "http://127.0.0.1:9", "--log", join(dir, "m.jsonl"), "--port", "0",
  ], { cwd: repoRoot, stdio: ["ignore", "ignore", "pipe"] });
  try {
    const url = await new Promise<string>((resolve, reject) => {
      let stderr = "";
      const guard = setTimeout(() => reject(new Error(`CLI did not report listening: ${stderr}`)), CLI_TIMEOUT_MS);
      child.stderr.setEncoding("utf8");
      child.stderr.on("data", (text: string) => {
        stderr += text;
        const match = /meter-proxy: listening on (http:\/\/127\.0\.0\.1:\d+)/.exec(stderr);
        if (match) {
          clearTimeout(guard);
          resolve(match[1]);
        }
      });
      child.on("exit", (code) => {
        clearTimeout(guard);
        reject(new Error(`CLI exited early with ${code}: ${stderr}`));
      });
    });
    assert.match(url, /^http:\/\/127\.0\.0\.1:\d+$/);
  } finally {
    const exited = new Promise<void>((resolve) => {
      if (child.exitCode !== null || child.signalCode !== null) resolve();
      else child.once("exit", () => resolve());
    });
    child.kill();
    await exited;
    rmSync(dir, { recursive: true, force: true });
  }
});
