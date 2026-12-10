import test from "node:test";
import assert from "node:assert/strict";
import { createServer, type Server } from "node:http";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import {
  __setTestAllowedByokOrigins,
  __setTestByokDnsLookup,
  createPinnedLookup,
  fetchPinnedByok,
  InvalidByokEndpointError,
  isBlockedIpAddress,
  isOpenRouterEndpoint,
  safeByokFetch,
  validateByokEndpoint,
  validateByokEndpointWithDns,
  type DnsLookupFn,
} from "../ai/byok-endpoint.js";
import { isUnifiedOpenRouterMode } from "../ai/jev.js";
import { chatByokKeyPresent, resolveChatLlmSelection, runChatRenderer } from "../ai/chat-llm.js";
import { requestProvider } from "../ai/answer.js";
import { readSettings, writeSettings, writeSettingsAsync } from "../gui/settings.js";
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

test("validateByokEndpointWithDns rejects DNS-resolved loopback, link-local, private, and IPv4-mapped IPv6 addresses", async () => {
  const blockedCases: readonly { label: string; records: readonly { address: string; family: number }[] }[] = [
    { label: "IPv4 loopback", records: [{ address: "127.0.0.1", family: 4 }] },
    { label: "IPv4 loopback range", records: [{ address: "127.42.0.1", family: 4 }] },
    { label: "IPv6 loopback", records: [{ address: "::1", family: 6 }] },
    { label: "IPv6 unspecified", records: [{ address: "::", family: 6 }] },
    { label: "AWS metadata link-local", records: [{ address: "169.254.169.254", family: 4 }] },
    { label: "RFC1918 10/8", records: [{ address: "10.0.0.1", family: 4 }] },
    { label: "RFC1918 172.16/12", records: [{ address: "172.16.5.10", family: 4 }] },
    { label: "RFC1918 192.168/16", records: [{ address: "192.168.1.42", family: 4 }] },
    { label: "CGNAT 100.64/10", records: [{ address: "100.64.0.1", family: 4 }] },
    { label: "IPv6 link-local", records: [{ address: "fe80::1", family: 6 }] },
    { label: "IPv6 link-local with zone", records: [{ address: "fe80::1%eth0", family: 6 }] },
    { label: "IPv6 ULA", records: [{ address: "fc00::1", family: 6 }] },
    { label: "IPv6 ULA fd00", records: [{ address: "fd12:3456:789a::1", family: 6 }] },
    { label: "IPv4-mapped IPv6 loopback", records: [{ address: "::ffff:127.0.0.1", family: 6 }] },
    { label: "IPv4-mapped IPv6 metadata", records: [{ address: "::ffff:169.254.169.254", family: 6 }] },
    { label: "IPv4-mapped IPv6 RFC1918", records: [{ address: "::ffff:10.0.0.1", family: 6 }] },
    { label: "IPv4-mapped IPv6 hex form", records: [{ address: "::ffff:7f00:1", family: 6 }] },
    {
      label: "mixed public and private records",
      records: [
        { address: "93.184.216.34", family: 4 },
        { address: "127.0.0.1", family: 4 },
      ],
    },
    {
      label: "mixed public IPv4 and loopback IPv6",
      records: [
        { address: "93.184.216.34", family: 4 },
        { address: "::1", family: 6 },
      ],
    },
  ];

  for (const tc of blockedCases) {
    const lookup: DnsLookupFn = async () => tc.records;
    const res = await validateByokEndpointWithDns("https://internal.example.test/v1/chat/completions", lookup);
    assert.equal(res.ok, false, `expected rejection for ${tc.label}`);
  }

  // Fails closed on empty DNS result
  const emptyRes = await validateByokEndpointWithDns("https://empty.example.test/v1/chat/completions", async () => []);
  assert.equal(emptyRes.ok, false);

  // Fails closed on DNS lookup error
  const errorRes = await validateByokEndpointWithDns("https://nxdomain.example.test/v1/chat/completions", async () => {
    const err = new Error("getaddrinfo ENOTFOUND") as NodeJS.ErrnoException;
    err.code = "ENOTFOUND";
    throw err;
  });
  assert.equal(errorRes.ok, false);
});

test("validateByokEndpointWithDns accepts public IPv4, IPv6, and public IPv4-mapped IPv6 DNS records", async () => {
  const publicLookup: DnsLookupFn = async () => [
    { address: "93.184.216.34", family: 4 },
    { address: "2606:2800:220:1:248:1893:25c8:1946", family: 6 },
    { address: "::ffff:8.8.8.8", family: 6 },
  ];

  const res = await validateByokEndpointWithDns("https://public.example.test/v1/chat/completions", publicLookup);
  assert.equal(res.ok, true);
  if (res.ok) {
    assert.deepEqual(res.addresses, [
      { address: "93.184.216.34", family: 4 },
      { address: "2606:2800:220:1:248:1893:25c8:1946", family: 6 },
      { address: "::ffff:8.8.8.8", family: 6 },
    ]);
  }

  assert.equal(isBlockedIpAddress("93.184.216.34"), false);
  assert.equal(isBlockedIpAddress("2606:2800:220:1:248:1893:25c8:1946"), false);
  assert.equal(isBlockedIpAddress("::ffff:8.8.8.8"), false);
  assert.equal(isBlockedIpAddress("not-an-ip"), true);
});

test("createPinnedLookup pins vetted addresses and refuses unexpected hostnames", async () => {
  const lookup = createPinnedLookup("api.example.test", [
    { address: "93.184.216.34", family: 4 },
    { address: "2606:2800:220:1:248:1893:25c8:1946", family: 6 },
  ]);

  // Single-address mode (Node 18 style)
  const single = await new Promise<{ address: string; family: number | undefined }>((resolve, reject) => {
    lookup("api.example.test", {}, (err, address, family) => {
      if (err) reject(err);
      else resolve({ address: String(address), family });
    });
  });
  assert.deepEqual(single, { address: "93.184.216.34", family: 4 });

  // Multi-address mode (Node 20+/22+ Happy Eyeballs style)
  const all = await new Promise<readonly { address: string; family: number }[]>((resolve, reject) => {
    (lookup as unknown as (
      host: string,
      opts: { all: true },
      cb: (err: NodeJS.ErrnoException | null, addrs: readonly { address: string; family: number }[]) => void,
    ) => void)("API.EXAMPLE.TEST", { all: true }, (err, addrs) => {
      if (err) reject(err);
      else resolve(addrs);
    });
  });
  assert.deepEqual(all, [
    { address: "93.184.216.34", family: 4 },
    { address: "2606:2800:220:1:248:1893:25c8:1946", family: 6 },
  ]);

  // Unexpected hostname must fail closed
  await assert.rejects(
    () => new Promise<void>((resolve, reject) => {
      lookup("evil.example.test", {}, (err) => {
        if (err) reject(err);
        else resolve();
      });
    }),
    /Refused unexpected DNS lookup/,
  );
});

test("POST /api/settings, writeSettingsAsync, and rocky config set reject DNS-resolved internal hostnames", async () => {
  const { home, root, cleanup } = hermetic();
  const env: NodeJS.ProcessEnv = { ...process.env, ROCKY_HOME: home };

  try {
    // 1. Offline mocked DNS resolving to private / loopback / metadata IPs
    __setTestByokDnsLookup(async (hostname) => {
      if (hostname === "loopback.example.test") return [{ address: "::1", family: 6 }];
      if (hostname === "metadata.example.test") return [{ address: "169.254.169.254", family: 4 }];
      if (hostname === "private.example.test") return [{ address: "10.0.0.5", family: 4 }];
      return [{ address: "93.184.216.34", family: 4 }];
    });

    await assert.rejects(
      () => writeSettingsAsync({ endpoint: "https://loopback.example.test/v1/chat/completions" }, env),
      InvalidByokEndpointError,
    );
    await assert.rejects(
      () => writeSettingsAsync({ endpoint: "https://metadata.example.test/latest/meta-data/" }, env),
      InvalidByokEndpointError,
    );

    const cliRejected = await configCommand(["set", "--stdin", "--json"], {
      env,
      stdinBytes: Buffer.from(JSON.stringify({
        byok_endpoint: "https://private.example.test/v1/chat/completions",
      }), "utf8"),
    });
    assert.equal(cliRejected, 1);
    assert.equal(readSettings(env).endpoint, "");

    await withGui(root, async (h) => {
      const baseUrl = `http://127.0.0.1:${h.port}`;
      for (const target of [
        "https://loopback.example.test/v1/chat/completions",
        "https://metadata.example.test/latest/meta-data/",
        "https://private.example.test/v1/chat/completions",
      ]) {
        const res = await fetch(`${baseUrl}/api/settings`, {
          method: "POST",
          headers: { "Content-Type": "application/json", "x-rocky-token": h.token },
          body: JSON.stringify({ endpoint: target }),
        });
        assert.equal(res.status, 400, `POST /api/settings must reject ${target}`);
      }
      assert.equal(readSettings(env).endpoint, "");

      // Public hostname passes and persists
      const okRes = await fetch(`${baseUrl}/api/settings`, {
        method: "POST",
        headers: { "Content-Type": "application/json", "x-rocky-token": h.token },
        body: JSON.stringify({ endpoint: "https://public.example.test/v1/chat/completions" }),
      });
      assert.equal(okRes.status, 200);
      assert.equal(readSettings(env).endpoint, "https://public.example.test/v1/chat/completions");
    });

    // 2. Real OS DNS check: ip6-localhost (resolves to ::1 locally on Linux, or fails closed if unresolvable)
    __setTestByokDnsLookup(undefined);
    await withGui(root, async (h) => {
      const target = "https://ip6-localhost/v1/chat/completions";
      const res = await fetch(`http://127.0.0.1:${h.port}/api/settings`, {
        method: "POST",
        headers: { "Content-Type": "application/json", "x-rocky-token": h.token },
        body: JSON.stringify({ endpoint: target }),
      });
      assert.equal(res.status, 400, "POST /api/settings must reject ip6-localhost");
      assert.notEqual(readSettings(env).endpoint, target);
    });
  } finally {
    __setTestByokDnsLookup(undefined);
    cleanup();
  }
});

test("requestProvider and byokFetchText reject internal-resolving hostnames before connecting and pin resolved IPs", async () => {
  const { home, cleanup } = hermetic();
  let listenerHit = false;
  let seenHostHeader = "";
  const listener: Server = createServer((req, res) => {
    listenerHit = true;
    seenHostHeader = String(req.headers.host ?? "");
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ choices: [{ message: { content: "pinned ok" } }] }));
  });
  await new Promise<void>((up) => listener.listen(0, "127.0.0.1", () => up()));
  const listenerPort = (listener.address() as { port: number }).port;

  try {
    // 1. Hostname resolving to 127.0.0.1 is rejected BEFORE opening any TCP socket
    __setTestByokDnsLookup(async () => [{ address: "127.0.0.1", family: 4 }]);
    const internalEndpoint = `https://rebind.example.test:${listenerPort}/v1/chat/completions`;
    writeFileSync(
      join(home, "gui.json"),
      JSON.stringify({
        provider: "openai",
        endpoint: internalEndpoint,
        model: "gpt-4o",
        key: "sk-secret",
        jevKey: "",
        openRouterKey: "",
        lang: "en",
      }),
    );

    const askOutcome = await requestProvider("hello");
    assert.equal(askOutcome.kind, "refused");
    if (askOutcome.kind === "refused") {
      assert.equal(askOutcome.status, 400);
    }
    assert.equal(listenerHit, false, "requestProvider must reject internal-resolving hostname before connecting");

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
    assert.equal(listenerHit, false, "byokFetchText must reject internal-resolving hostname before connecting");

    // 2. Verify IP pinning: fetchPinnedByok connects strictly to the pinned address
    //    without issuing a second DNS lookup, while preserving the original Host header.
    let dnsCalls = 0;
    __setTestByokDnsLookup(async () => {
      dnsCalls += 1;
      return [{ address: "127.0.0.1", family: 4 }];
    });
    const pinnedRes = await fetchPinnedByok(
      {
        ok: true,
        url: new URL(`http://pinned-provider.example.test:${listenerPort}/v1/chat/completions`),
        origin: `http://pinned-provider.example.test:${listenerPort}`,
        addresses: [{ address: "127.0.0.1", family: 4 }],
        isTestAllowedOrigin: true,
      },
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ model: "gpt-4o", messages: [{ role: "user", content: "hi" }] }),
        redirect: "error",
      },
    );
    assert.equal(pinnedRes.status, 200);
    assert.equal(listenerHit, true);
    assert.equal(seenHostHeader, `pinned-provider.example.test:${listenerPort}`);
    assert.equal(dnsCalls, 0, "fetchPinnedByok must not perform a second DNS lookup");

    // 3. safeByokFetch rejects internal-resolving hostnames with InvalidByokEndpointError
    await assert.rejects(
      () => safeByokFetch("https://rebind.example.test/v1/chat/completions", {}, async () => [
        { address: "192.168.1.10", family: 4 },
      ]),
      InvalidByokEndpointError,
    );
  } finally {
    __setTestByokDnsLookup(undefined);
    await new Promise<void>((down) => listener.close(() => down()));
    cleanup();
  }
});
