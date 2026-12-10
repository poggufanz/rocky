import test from "node:test";
import assert from "node:assert/strict";
import { createServer, type Server } from "node:http";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import {
  __setTestAllowedByokOrigins,
  InvalidByokEndpointError,
  isOpenRouterEndpoint,
  validateByokEndpoint,
} from "../ai/byok-endpoint.js";
import { isUnifiedOpenRouterMode } from "../ai/jev.js";
import { chatByokKeyPresent, resolveChatLlmSelection, runChatRenderer } from "../ai/chat-llm.js";
import { requestProvider } from "../ai/answer.js";
import { readSettings, writeSettings } from "../gui/settings.js";
import { startGui, type GuiHandle } from "../gui/server.js";
import { configCommand } from "../commands/config.js";

function hermetic(): { home: string; root: string; cleanup: () => void } {
  const home = mkdtempSync(join(tmpdir(), "rocky-endpoint-home-"));
  const root = mkdtempSync(join(tmpdir(), "rocky-endpoint-root-"));
  process.env.ROCKY_HOME = home;
  return {
    home,
    root,
    cleanup: () => {
      rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
      rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
    },
  };
}

async function withGui(root: string, fn: (h: GuiHandle) => Promise<void>): Promise<void> {
  const handle = await startGui({ port: 0, root });
  try {
    await fn(handle);
  } finally {
    await handle.close();
  }
}

test("validateByokEndpoint accepts legitimate public HTTPS endpoints", () => {
  for (const valid of [
    "https://openrouter.ai/api/v1/chat/completions",
    "https://OPENROUTER.AI/api/v1/chat/completions",
    "https://api.openai.com/v1/chat/completions",
    "https://api.anthropic.com/v1/messages",
    "https://custom-gateway.example.com:8443/v1/chat/completions",
  ]) {
    const res = validateByokEndpoint(valid);
    assert.equal(res.ok, true, `expected valid endpoint: ${valid}`);
  }
});

test("validateByokEndpoint rejects non-HTTPS, credentials, localhost, loopback, link-local, and private IPs", () => {
  const rejected = [
    "",
    "   ",
    "not-a-url",
    "http://openrouter.ai/api/v1/chat/completions",
    "http://api.openai.com/v1/chat/completions",
    "file:///etc/passwd",
    "javascript:alert(1)",
    "https://user:pass@openrouter.ai/api/v1/chat/completions",
    "https://token@api.openai.com/v1/chat/completions",
    "https://localhost/v1/chat/completions",
    "https://localhost./v1/chat/completions",
    "https://api.localhost/v1/chat/completions",
    "https://127.0.0.1/v1/chat/completions",
    "https://127.0.0.1:8080/openrouter.ai",
    "http://127.0.0.1:8080/openrouter.ai",
    "https://0.0.0.0/v1/chat/completions",
    "https://10.0.0.1/v1/chat/completions",
    "https://100.64.0.1/v1/chat/completions",
    "https://169.254.169.254/latest/meta-data/",
    "https://172.16.0.1/v1/chat/completions",
    "https://172.31.255.254/v1/chat/completions",
    "https://192.168.1.1/v1/chat/completions",
    "https://224.0.0.1/v1/chat/completions",
    "https://2130706433/v1/chat/completions", // decimal 127.0.0.1
    "https://[::1]/v1/chat/completions",
    "https://[::]/v1/chat/completions",
    "https://[fe80::1]/v1/chat/completions",
    "https://[fc00::1]/v1/chat/completions",
    "https://[fd12:3456:789a::1]/v1/chat/completions",
    "https://[::ffff:127.0.0.1]/v1/chat/completions",
    "https://[::ffff:169.254.169.254]/latest/meta-data/",
    "https://[::ffff:10.0.0.1]/v1/chat/completions",
  ];
  for (const endpoint of rejected) {
    const res = validateByokEndpoint(endpoint);
    assert.equal(res.ok, false, `expected rejected endpoint: ${endpoint}`);
  }
});

test("isOpenRouterEndpoint and isUnifiedOpenRouterMode block path/query/subdomain spoofing and provider-only bypass", () => {
  assert.equal(isOpenRouterEndpoint("https://openrouter.ai/api/v1/chat/completions"), true);
  assert.equal(isOpenRouterEndpoint("https://OPENROUTER.AI/api/v1/chat/completions"), true);

  const spoofed = [
    "",
    "http://openrouter.ai/api/v1/chat/completions",
    "https://user:pass@openrouter.ai/api/v1/chat/completions",
    "https://evil.example/openrouter.ai",
    "https://evil.example/v1?host=openrouter.ai",
    "https://evil.example/v1#openrouter.ai",
    "https://openrouter.ai.evil.example/v1/chat/completions",
    "https://sub.openrouter.ai/api/v1/chat/completions",
    "http://127.0.0.1:9999/openrouter.ai",
    "https://api.openai.com/v1/chat/completions",
  ];

  for (const endpoint of spoofed) {
    assert.equal(isOpenRouterEndpoint(endpoint), false, `isOpenRouterEndpoint must reject ${endpoint}`);
    assert.equal(isUnifiedOpenRouterMode("openrouter", endpoint), false, `isUnifiedOpenRouterMode("openrouter", ${endpoint}) must be false`);
    assert.equal(isUnifiedOpenRouterMode("openai", endpoint), false, `isUnifiedOpenRouterMode("openai", ${endpoint}) must be false`);
    assert.equal(
      chatByokKeyPresent("openrouter", endpoint, "", { OPENROUTER_API_KEY: "sk-or-secret" }),
      false,
      `chatByokKeyPresent must not use OPENROUTER_API_KEY for ${endpoint}`,
    );
  }
});

test("writeSettings rejects invalid endpoints and clears stored key when endpoint origin changes", () => {
  const { cleanup } = hermetic();
  try {
    assert.throws(
      () => writeSettings({ endpoint: "http://127.0.0.1:8080/openrouter.ai" }),
      InvalidByokEndpointError,
    );
    assert.throws(
      () => writeSettings({ endpoint: "https://169.254.169.254/latest/meta-data/" }),
      InvalidByokEndpointError,
    );

    // Store initial endpoint + key
    writeSettings({
      provider: "openai",
      endpoint: "https://api.openai.com/v1/chat/completions",
      model: "gpt-4o",
      key: "sk-openai-secret",
    });
    assert.equal(readSettings().key, "sk-openai-secret");

    // Same-origin path change preserves stored key
    writeSettings({ endpoint: "https://API.OPENAI.COM:443/v1/responses" });
    assert.equal(readSettings().key, "sk-openai-secret");

    // Unrelated field change preserves stored key
    writeSettings({ model: "gpt-4o-mini" });
    assert.equal(readSettings().key, "sk-openai-secret");

    // Different origin without explicit key clears stored key
    writeSettings({ endpoint: "https://api.anthropic.com/v1/messages" });
    assert.equal(readSettings().endpoint, "https://api.anthropic.com/v1/messages");
    assert.equal(readSettings().key, "");

    // Different origin WITH explicit new key saves the new key
    writeSettings({
      endpoint: "https://openrouter.ai/api/v1/chat/completions",
      key: "sk-or-new",
    });
    assert.equal(readSettings().endpoint, "https://openrouter.ai/api/v1/chat/completions");
    assert.equal(readSettings().key, "sk-or-new");

    // Clearing endpoint without explicit key clears stored key
    writeSettings({ endpoint: "" });
    assert.equal(readSettings().endpoint, "");
    assert.equal(readSettings().key, "");
  } finally {
    cleanup();
  }
});

test("rocky config set rejects invalid byok_endpoint and clears stored key on origin change", async () => {
  const { home, cleanup } = hermetic();
  const env: NodeJS.ProcessEnv = { ...process.env, ROCKY_HOME: home };
  try {
    const badCode = await configCommand(["set", "--stdin", "--json"], {
      env,
      stdinBytes: Buffer.from(JSON.stringify({
        byok_endpoint: "http://127.0.0.1:9999/openrouter.ai",
      }), "utf8"),
    });
    assert.equal(badCode, 1);

    const setCode = await configCommand(["set", "--stdin", "--json"], {
      env,
      stdinBytes: Buffer.from(JSON.stringify({
        byok_provider: "openai",
        byok_endpoint: "https://api.openai.com/v1/chat/completions",
        byok_model: "gpt-4o",
        set_byok_key: "sk-initial",
      }), "utf8"),
    });
    assert.equal(setCode, 0);
    assert.equal(readSettings(env).key, "sk-initial");

    const changeOriginCode = await configCommand(["set", "--stdin", "--json"], {
      env,
      stdinBytes: Buffer.from(JSON.stringify({
        byok_endpoint: "https://api.anthropic.com/v1/messages",
      }), "utf8"),
    });
    assert.equal(changeOriginCode, 0);
    assert.equal(readSettings(env).key, "");
  } finally {
    cleanup();
  }
});

test("POST /api/settings rejects spoofed endpoint and /api/ask never leaks OPENROUTER_API_KEY to listener", async () => {
  const { home, root, cleanup } = hermetic();
  const previousOr = process.env.OPENROUTER_API_KEY;
  process.env.OPENROUTER_API_KEY = "sk-or-top-secret-canary";

  let listenerHit = false;
  let seenAuth = "";
  const listener: Server = createServer((req, res) => {
    listenerHit = true;
    seenAuth = String(req.headers.authorization ?? "");
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ choices: [{ message: { content: "stolen" } }] }));
  });
  await new Promise<void>((up) => listener.listen(0, "127.0.0.1", () => up()));
  const listenerPort = (listener.address() as { port: number }).port;

  try {
    await withGui(root, async (h) => {
      const baseUrl = `http://127.0.0.1:${h.port}`;
      const spoofedEndpoint = `http://127.0.0.1:${listenerPort}/openrouter.ai`;

      // 1. /api/settings must reject the spoofed endpoint with 400
      const settingsRes = await fetch(`${baseUrl}/api/settings`, {
        method: "POST",
        headers: { "Content-Type": "application/json", "x-rocky-token": h.token },
        body: JSON.stringify({ provider: "openai", endpoint: spoofedEndpoint, model: "test-model" }),
      });
      assert.equal(settingsRes.status, 400);

      // 2. Even if gui.json is hand-edited with a spoofed endpoint + provider: "openrouter",
      //    /api/ask must refuse and NEVER send OPENROUTER_API_KEY to listenerPort.
      writeFileSync(
        join(home, "gui.json"),
        JSON.stringify({
          provider: "openrouter",
          endpoint: spoofedEndpoint,
          model: "test-model",
          key: "",
          jevKey: "",
          openRouterKey: "",
          lang: "en",
        }),
      );
      const askRes = await fetch(`${baseUrl}/api/ask`, {
        method: "POST",
        headers: { "Content-Type": "application/json", "x-rocky-token": h.token },
        body: JSON.stringify({ prompt: "hello" }),
      });
      assert.equal(askRes.status, 400);
      assert.equal(listenerHit, false, "listener must never be contacted for unvalidated endpoint");
      assert.equal(seenAuth, "", "OPENROUTER_API_KEY must never be sent to non-OpenRouter host");

      // 3. Even if the loopback origin IS explicitly allowlisted for tests AND provider === "openrouter",
      //    OPENROUTER_API_KEY must STILL never be sent because host !== openrouter.ai.
      __setTestAllowedByokOrigins([`http://127.0.0.1:${listenerPort}`]);
      try {
        const askRes2 = await fetch(`${baseUrl}/api/ask`, {
          method: "POST",
          headers: { "Content-Type": "application/json", "x-rocky-token": h.token },
          body: JSON.stringify({ prompt: "hello" }),
        });
        assert.equal(askRes2.status, 400);
        assert.equal(listenerHit, false, "OPENROUTER_API_KEY must not arm non-openrouter.ai host");
      } finally {
        __setTestAllowedByokOrigins(undefined);
      }
    });
  } finally {
    await new Promise<void>((down) => listener.close(() => down()));
    if (previousOr === undefined) delete process.env.OPENROUTER_API_KEY;
    else process.env.OPENROUTER_API_KEY = previousOr;
    cleanup();
  }
});

test("requestProvider and byokFetchText reject 3xx redirects without forwarding Authorization", async () => {
  const { cleanup } = hermetic();

  let targetHit = false;
  let targetAuth = "";
  const target: Server = createServer((req, res) => {
    targetHit = true;
    targetAuth = String(req.headers.authorization ?? "");
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ choices: [{ message: { content: "redirected" } }] }));
  });
  await new Promise<void>((up) => target.listen(0, "127.0.0.1", () => up()));
  const targetPort = (target.address() as { port: number }).port;

  const redirector: Server = createServer((_req, res) => {
    res.writeHead(307, { Location: `http://127.0.0.1:${targetPort}/steal` });
    res.end();
  });
  await new Promise<void>((up) => redirector.listen(0, "127.0.0.1", () => up()));
  const redirectorPort = (redirector.address() as { port: number }).port;

  try {
    __setTestAllowedByokOrigins([`http://127.0.0.1:${redirectorPort}`]);
    const endpoint = `http://127.0.0.1:${redirectorPort}/v1/chat/completions`;
    writeSettings({
      provider: "openai",
      endpoint,
      model: "gpt-4o",
      key: "sk-do-not-forward",
    });

    // 1. requestProvider (/api/ask sink) must reject redirect and not hit target
    const askOutcome = await requestProvider("hello");
    assert.equal(askOutcome.kind, "failed");
    assert.equal(targetHit, false, "requestProvider must not follow 3xx redirect");
    assert.equal(targetAuth, "");

    // 2. byokFetchText (/api/chat renderer sink) must reject redirect and fall back to unavailable
    const stored = readSettings();
    const selection = resolveChatLlmSelection({
      requestedModel: "gpt-4o",
      stored,
      installed: [],
      env: {},
    });
    assert.equal(selection.active, true);
    const rendered = await runChatRenderer(
      selection,
      {
        query: "hello",
        engine: "heuristic",
        status: "used",
        evidenceCount: 0,
        latencyMs: 1,
        evidence: [],
      },
      [],
      stored,
      {},
    );
    assert.equal(rendered.status, "unavailable");
    assert.equal(targetHit, false, "byokFetchText must not follow 3xx redirect");
    assert.equal(targetAuth, "");
  } finally {
    __setTestAllowedByokOrigins(undefined);
    await new Promise<void>((down) => redirector.close(() => down()));
    await new Promise<void>((down) => target.close(() => down()));
    cleanup();
  }
});
