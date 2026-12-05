#!/usr/bin/env node
// Loopback token-metering proxy for the v7 benchmark (fallback cost source).
//
// Forwards every request to --target unchanged (except hop-by-hop headers and
// accept-encoding, which is forced to identity so usage stays parseable) and
// appends one JSONL line per request to --log with metadata and token counters
// only. Prompt and completion bodies are never written anywhere: the request
// body is streamed straight through, and the response is parsed in memory
// within MAX_PARSE_BYTES, then dropped.
//
// Usage: node scripts/eval/meter-proxy.mjs --target <url> --log <path> [--port <n>]

import { appendFileSync, realpathSync } from "node:fs";
import { createServer, request as httpRequest } from "node:http";
import { request as httpsRequest } from "node:https";
import { fileURLToPath, pathToFileURL } from "node:url";

/** Upper bound on bytes held in memory to parse one response (JSON body or one SSE line). */
export const MAX_PARSE_BYTES = 1024 * 1024;

const LOOPBACK_HOSTS = new Set(["127.0.0.1", "::1", "localhost"]);
const HOP_BY_HOP = new Set([
  "connection", "keep-alive", "proxy-authenticate", "proxy-authorization",
  "te", "trailers", "transfer-encoding", "upgrade", "host",
]);

function forwardHeaders(headers) {
  // RFC 9110 §7.6.1: headers named in `connection` are hop-by-hop too.
  const named = new Set(String(headers.connection ?? "").split(",").map((name) => name.trim().toLowerCase()));
  const out = {};
  for (const [name, value] of Object.entries(headers)) {
    if (value === undefined || HOP_BY_HOP.has(name) || named.has(name)) continue;
    out[name] = value;
  }
  return out;
}

function emptyCounters() {
  return { model: null, inputTokens: null, outputTokens: null, cacheReadTokens: null, cacheWriteTokens: null };
}

const num = (value) => (typeof value === "number" && Number.isFinite(value) ? value : undefined);

// One parsed JSON object (whole body or one SSE `data:` payload). Later values
// win, so Anthropic's message_delta output_tokens (cumulative) replaces the
// message_start placeholder, and OpenAI's final usage chunk fills the rest.
function absorb(counters, object) {
  if (object === null || typeof object !== "object") return;
  const model = object.model ?? object.message?.model;
  if (typeof model === "string") counters.model = model;
  const usage = object.usage ?? object.message?.usage;
  if (usage === null || typeof usage !== "object") return;
  const set = (key, value) => { if (value !== undefined) counters[key] = value; };
  // Anthropic
  set("inputTokens", num(usage.input_tokens));
  set("outputTokens", num(usage.output_tokens));
  set("cacheReadTokens", num(usage.cache_read_input_tokens));
  set("cacheWriteTokens", num(usage.cache_creation_input_tokens));
  // OpenAI chat completions
  set("inputTokens", num(usage.prompt_tokens));
  set("outputTokens", num(usage.completion_tokens));
  set("cacheReadTokens", num(usage.prompt_tokens_details?.cached_tokens));
}

function tryAbsorb(counters, text) {
  try {
    absorb(counters, JSON.parse(text));
  } catch {
    // Note: unparseable payloads just leave counters null; the line still logs status and bytes.
  }
}

// Streaming meter: never holds more than MAX_PARSE_BYTES of the response.
// Exported for deterministic chunk-boundary tests.
export function createMeter(contentType) {
  const counters = emptyCounters();
  const sse = /text\/event-stream/i.test(contentType);
  const json = !sse && /json/i.test(contentType);
  let held = [];
  let heldBytes = 0;
  let overflow = false;

  const feedSse = (chunk) => {
    let start = 0;
    for (let newline = chunk.indexOf(10); newline !== -1; newline = chunk.indexOf(10, start)) {
      const tail = chunk.subarray(start, newline);
      // A line that completes in this chunk can still exceed the bound: never parse it.
      if (!overflow && heldBytes + tail.length <= MAX_PARSE_BYTES) {
        const line = Buffer.concat([...held, tail]).toString("utf8").replace(/\r$/, "");
        if (line.startsWith("data:")) {
          const payload = line.slice(5).trim();
          if (payload !== "[DONE]") tryAbsorb(counters, payload);
        }
      }
      held = [];
      heldBytes = 0;
      overflow = false;
      start = newline + 1;
    }
    const rest = chunk.subarray(start);
    if (overflow || rest.length === 0) return;
    if (heldBytes + rest.length > MAX_PARSE_BYTES) {
      held = [];
      heldBytes = 0;
      overflow = true; // skip the rest of this oversized line
      return;
    }
    held.push(Buffer.from(rest));
    heldBytes += rest.length;
  };

  const feedJson = (chunk) => {
    if (overflow) return;
    if (heldBytes + chunk.length > MAX_PARSE_BYTES) {
      held = [];
      heldBytes = 0;
      overflow = true;
      return;
    }
    held.push(chunk);
    heldBytes += chunk.length;
  };

  return {
    feed: sse ? feedSse : json ? feedJson : () => {},
    finish() {
      if (json && !overflow && heldBytes > 0) tryAbsorb(counters, Buffer.concat(held).toString("utf8"));
      held = [];
      return counters;
    },
  };
}

function assertLoopback(host) {
  if (!LOOPBACK_HOSTS.has(host)) {
    throw new Error(`meter-proxy: host ${JSON.stringify(host)} is not loopback; use 127.0.0.1`);
  }
}

/**
 * @param {{ targetBaseUrl: string, logPath: string, host?: string, port?: number }} options
 * @returns {Promise<{ url: string, close: () => Promise<void> }>}
 */
export async function createMeterProxy({ targetBaseUrl, logPath, host = "127.0.0.1", port = 0 }) {
  assertLoopback(host);
  const target = new URL(targetBaseUrl);
  if (target.protocol !== "http:" && target.protocol !== "https:") {
    throw new Error(`meter-proxy: target must be http or https, got ${target.protocol}`);
  }
  if (typeof logPath !== "string" || logPath.length === 0) throw new Error("meter-proxy: logPath is required");
  const send = target.protocol === "https:" ? httpsRequest : httpRequest;
  const basePath = target.pathname.replace(/\/+$/, "");

  const server = createServer((req, res) => {
    const startedAt = Date.now();
    const ts = new Date(startedAt).toISOString();
    let logged = false;
    const log = (status, counters, responseBytes) => {
      if (logged) return;
      logged = true;
      const entry = { ts, status, ...counters, responseBytes, durationMs: Date.now() - startedAt };
      appendFileSync(logPath, `${JSON.stringify(entry)}\n`);
    };

    const upstream = send({
      protocol: target.protocol,
      hostname: target.hostname,
      port: target.port || undefined,
      method: req.method,
      path: `${basePath}${req.url ?? "/"}`,
      headers: { ...forwardHeaders(req.headers), host: target.host, "accept-encoding": "identity" },
    }, (upstreamRes) => {
      const status = upstreamRes.statusCode ?? 502;
      const meter = createMeter(String(upstreamRes.headers["content-type"] ?? ""));
      let responseBytes = 0;
      res.writeHead(status, forwardHeaders(upstreamRes.headers));
      upstreamRes.on("data", (chunk) => {
        responseBytes += chunk.length;
        meter.feed(chunk);
        res.write(chunk);
      });
      upstreamRes.on("end", () => {
        // Log before ending the client response so a caller that sees the end can read the line.
        log(status, meter.finish(), responseBytes);
        res.end();
      });
      upstreamRes.on("error", () => {
        log(status, meter.finish(), responseBytes);
        res.destroy();
      });
    });

    upstream.on("error", (error) => {
      log(502, emptyCounters(), 0);
      if (!res.headersSent) {
        res.writeHead(502, { "content-type": "text/plain" });
        res.end(`meter-proxy: upstream error: ${error.code ?? error.message}\n`);
      } else {
        res.destroy();
      }
    });
    req.on("aborted", () => upstream.destroy());
    req.pipe(upstream);
  });

  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(port, host, () => {
      server.off("error", reject);
      resolve();
    });
  });
  const address = server.address();
  const shownHost = address.family === "IPv6" ? `[${address.address}]` : address.address;
  return {
    url: `http://${shownHost}:${address.port}`,
    close: () => new Promise((resolve, reject) => {
      server.close((error) => (error ? reject(error) : resolve()));
      server.closeAllConnections?.();
    }),
  };
}

function parseCliArgs(argv) {
  const options = {};
  for (let i = 0; i < argv.length; i += 1) {
    const flag = argv[i];
    const value = argv[i + 1];
    if (flag === "--target") options.targetBaseUrl = value;
    else if (flag === "--log") options.logPath = value;
    else if (flag === "--port") options.port = Number(value);
    else throw new Error(`meter-proxy: unknown argument ${flag}`);
    i += 1;
  }
  if (!options.targetBaseUrl || !options.logPath) {
    throw new Error("usage: node scripts/eval/meter-proxy.mjs --target <url> --log <path> [--port <n>]");
  }
  if (options.port !== undefined && (!Number.isInteger(options.port) || options.port < 0 || options.port > 65535)) {
    throw new Error("meter-proxy: --port must be an integer 0-65535");
  }
  return options;
}

// Relative argv paths, symlinks, and Windows drive-letter casing must all still count as a direct run.
function isDirectRun(argvPath) {
  if (!argvPath) return false;
  const canonical = (path) => {
    try {
      return realpathSync(path);
    } catch {
      return path;
    }
  };
  const self = canonical(fileURLToPath(import.meta.url));
  const invoked = canonical(fileURLToPath(pathToFileURL(argvPath)));
  return process.platform === "win32" ? self.toLowerCase() === invoked.toLowerCase() : self === invoked;
}

if (isDirectRun(process.argv[1])) {
  try {
    const proxy = await createMeterProxy(parseCliArgs(process.argv.slice(2)));
    process.stderr.write(`meter-proxy: listening on ${proxy.url}\n`);
    const stop = () => { proxy.close().finally(() => process.exit(0)); };
    process.on("SIGINT", stop);
    process.on("SIGTERM", stop);
  } catch (error) {
    process.stderr.write(`${error.message}\n`);
    process.exit(2);
  }
}
