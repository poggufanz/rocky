/**
 * Shared BYOK endpoint URL validation and strict OpenRouter host matching.
 *
 * Security invariants:
 * - BYOK endpoints must be valid `https:` URLs without embedded credentials
 *   and must not target localhost, loopback, link-local, or private IP literals.
 * - `OPENROUTER_API_KEY` may only be attached when the parsed endpoint URL is
 *   strictly `https://openrouter.ai` (exact hostname match, no credentials).
 * - A test-only in-process loopback allowlist exists solely for local HTTP stub
 *   servers in unit/integration tests and NEVER affects `isOpenRouterEndpoint`.
 */

import { lookup as dnsLookup } from "node:dns/promises";
import { request as httpRequest, type RequestOptions as HttpRequestOptions } from "node:http";
import { request as httpsRequest } from "node:https";
import { isIP } from "node:net";

export class InvalidByokEndpointError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "InvalidByokEndpointError";
  }
}

export type EndpointValidationResult =
  | { readonly ok: true; readonly url: URL; readonly origin: string }
  | { readonly ok: false; readonly error: string };

export interface ResolvedAddress {
  readonly address: string;
  readonly family: 4 | 6;
}

export interface ValidatedByokEndpoint {
  readonly ok: true;
  readonly url: URL;
  readonly origin: string;
  readonly addresses: readonly ResolvedAddress[];
  readonly isTestAllowedOrigin: boolean;
}

export type ResolvedEndpointValidationResult =
  | ValidatedByokEndpoint
  | { readonly ok: false; readonly error: string };

export type DnsLookupFn = (
  hostname: string,
  options: { all: true },
) => Promise<readonly { address: string; family: number }[]>;

export interface PinnedByokFetchInit {
  readonly method?: string;
  readonly headers?: Record<string, string>;
  readonly body?: string;
  readonly signal?: AbortSignal;
  readonly redirect?: "error";
}

let testAllowedLoopbackOrigins: ReadonlySet<string> | undefined;
let testByokDnsLookup: DnsLookupFn | undefined;

const defaultDnsLookup: DnsLookupFn = async (hostname, options) => {
  const results = await dnsLookup(hostname, options);
  return results;
};

/**
 * Test-only DNS lookup override for hermetic offline tests.
 * Production code never calls this.
 */
export function __setTestByokDnsLookup(fn: DnsLookupFn | undefined): void {
  testByokDnsLookup = fn;
}

/**
 * Test-only allowlist for ephemeral loopback HTTP stub servers (127.0.0.1 / [::1]).
 * Production code never calls this. Never alters `isOpenRouterEndpoint`, so
 * `OPENROUTER_API_KEY` can never be sent to an allowlisted loopback server.
 */
export function __setTestAllowedByokOrigins(origins: readonly string[] | undefined): void {
  if (origins === undefined || origins.length === 0) {
    testAllowedLoopbackOrigins = undefined;
    return;
  }
  const normalized = new Set<string>();
  for (const raw of origins) {
    const parsed = new URL(raw);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") continue;
    const host = parsed.hostname.toLowerCase();
    if (host !== "127.0.0.1" && host !== "[::1]") continue;
    normalized.add(parsed.origin.toLowerCase());
  }
  testAllowedLoopbackOrigins = normalized.size > 0 ? normalized : undefined;
}

function isBlockedIpv4(octets: readonly [number, number, number, number]): boolean {
  const [a, b] = octets;
  if (a === 0) return true; // 0.0.0.0/8 unspecified
  if (a === 10) return true; // 10.0.0.0/8 private
  if (a === 100 && b >= 64 && b <= 127) return true; // 100.64.0.0/10 CGNAT
  if (a === 127) return true; // 127.0.0.0/8 loopback
  if (a === 169 && b === 254) return true; // 169.254.0.0/16 link-local / metadata
  if (a === 172 && b >= 16 && b <= 31) return true; // 172.16.0.0/12 private
  if (a === 192 && b === 0 && octets[2] === 0) return true; // IETF protocol assignments (RFC 6890)
  if (a === 192 && b === 168) return true; // 192.168.0.0/16 private
  if (a >= 224) return true; // 224.0.0.0/4 multicast + 240.0.0.0/4 reserved
  return false;
}

function parseIpv4Literal(host: string): [number, number, number, number] | undefined {
  const parts = host.split(".");
  if (parts.length !== 4) return undefined;
  const nums: number[] = [];
  for (const part of parts) {
    if (!/^\d{1,3}$/.test(part)) return undefined;
    const value = Number(part);
    if (!Number.isInteger(value) || value < 0 || value > 255) return undefined;
    nums.push(value);
  }
  return [nums[0]!, nums[1]!, nums[2]!, nums[3]!];
}

function expandIpv6(raw: string): number[] | undefined {
  const withoutZone = raw.split("%")[0] ?? raw;
  const halves = withoutZone.split("::");
  if (halves.length > 2) return undefined;

  const parseGroups = (part: string): number[] | undefined => {
    if (part.length === 0) return [];
    const tokens = part.split(":");
    const groups: number[] = [];
    for (let i = 0; i < tokens.length; i += 1) {
      const token = tokens[i]!;
      if (token.includes(".")) {
        if (i !== tokens.length - 1) return undefined;
        const ipv4 = parseIpv4Literal(token);
        if (ipv4 === undefined) return undefined;
        groups.push((ipv4[0] << 8) | ipv4[1], (ipv4[2] << 8) | ipv4[3]);
      } else {
        if (!/^[0-9a-f]{1,4}$/i.test(token)) return undefined;
        groups.push(Number.parseInt(token, 16));
      }
    }
    return groups;
  };

  if (halves.length === 1) {
    const groups = parseGroups(halves[0]!);
    return groups !== undefined && groups.length === 8 ? groups : undefined;
  }

  const left = parseGroups(halves[0]!);
  const right = parseGroups(halves[1]!);
  if (left === undefined || right === undefined) return undefined;
  const missing = 8 - (left.length + right.length);
  if (missing < 1) return undefined;
  return [...left, ...new Array<number>(missing).fill(0), ...right];
}

function stripBrackets(host: string): string {
  return host.startsWith("[") && host.endsWith("]") ? host.slice(1, -1) : host;
}

function isBlockedIpv6(rawIpv6: string): boolean {
  const inner = rawIpv6.toLowerCase();
  const groups = expandIpv6(inner);
  if (groups === undefined) return true; // Reject malformed IPv6 literals conservatively.

  const allZeroPrefix = groups.slice(0, 7).every((g) => g === 0);
  if (allZeroPrefix && (groups[7] === 0 || groups[7] === 1)) return true; // :: and ::1

  const first = groups[0]!;
  if ((first & 0xfe00) === 0xfc00) return true; // fc00::/7 unique local
  if ((first & 0xffc0) === 0xfe80) return true; // fe80::/10 link-local
  if ((first & 0xff00) === 0xff00) return true; // ff00::/8 multicast

  // IPv4-mapped IPv6 (::ffff:a.b.c.d / ::ffff:xxxx:yyyy)
  const isIpv4Mapped =
    groups[0] === 0 &&
    groups[1] === 0 &&
    groups[2] === 0 &&
    groups[3] === 0 &&
    groups[4] === 0 &&
    groups[5] === 0xffff;
  if (isIpv4Mapped) {
    const hi = groups[6]!;
    const lo = groups[7]!;
    return isBlockedIpv4([(hi >> 8) & 0xff, hi & 0xff, (lo >> 8) & 0xff, lo & 0xff]);
  }

  return false;
}

function isBlockedIpv6Literal(bracketedHost: string): boolean {
  return isBlockedIpv6(bracketedHost.slice(1, -1));
}

/**
 * Checks whether a bare IPv4 or IPv6 address (such as one returned by DNS lookup)
 * falls in any blocked loopback, link-local, private, unspecified, CGNAT, or
 * multicast range, including IPv4-mapped IPv6 addresses (`::ffff:a.b.c.d`).
 * Fails closed (returns true) for malformed or non-IP strings.
 */
export function isBlockedIpAddress(address: string): boolean {
  const trimmed = stripBrackets(address.trim()).toLowerCase();
  if (trimmed.length === 0) return true;

  const ipv4 = parseIpv4Literal(trimmed);
  if (ipv4 !== undefined) {
    return isBlockedIpv4(ipv4);
  }

  if (trimmed.includes(":")) {
    const withoutZone = trimmed.split("%")[0] ?? trimmed;
    if (isIP(withoutZone) !== 6) return true;
    return isBlockedIpv6(trimmed);
  }

  return true;
}

function isBlockedHostname(hostname: string): boolean {
  const lower = hostname.toLowerCase();
  const normalized = lower.endsWith(".") ? lower.slice(0, -1) : lower;
  if (normalized.length === 0) return true;
  if (normalized === "localhost" || normalized.endsWith(".localhost")) return true;

  if (normalized.startsWith("[") && normalized.endsWith("]")) {
    return isBlockedIpv6Literal(normalized);
  }

  const ipv4 = parseIpv4Literal(normalized);
  if (ipv4 !== undefined) {
    return isBlockedIpv4(ipv4);
  }

  return false;
}

/**
 * Validates a non-empty BYOK endpoint URL.
 * Rejects non-HTTPS schemes, embedded credentials, localhost, loopback,
 * link-local, and private IP literals.
 */
export function validateByokEndpoint(endpoint: string): EndpointValidationResult {
  const trimmed = endpoint.trim();
  if (trimmed.length === 0) {
    return { ok: false, error: "BYOK endpoint must be a valid HTTPS URL." };
  }

  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return { ok: false, error: "BYOK endpoint must be a valid HTTPS URL." };
  }

  if (parsed.username.length > 0 || parsed.password.length > 0) {
    return { ok: false, error: "BYOK endpoint must not include credentials." };
  }

  const origin = parsed.origin.toLowerCase();
  if (testAllowedLoopbackOrigins !== undefined && testAllowedLoopbackOrigins.has(origin)) {
    return { ok: true, url: parsed, origin };
  }

  if (parsed.protocol !== "https:") {
    return { ok: false, error: "BYOK endpoint must use https://." };
  }

  if (isBlockedHostname(parsed.hostname)) {
    return { ok: false, error: "BYOK endpoint cannot target localhost, loopback, link-local, or private network addresses." };
  }

  return { ok: true, url: parsed, origin };
}

/**
 * Validates a BYOK endpoint URL and resolves its hostname via DNS (all A and AAAA
 * records), failing closed if resolution fails, returns no records, or any resolved
 * IP falls in a blocked loopback, link-local, or private range.
 *
 * Preserves the test-only loopback allowlist (`__setTestAllowedByokOrigins`) so
 * hermetic tests using local HTTP stub servers continue to work.
 */
export async function validateByokEndpointWithDns(
  endpoint: string,
  lookupOverride?: DnsLookupFn,
): Promise<ResolvedEndpointValidationResult> {
  const base = validateByokEndpoint(endpoint);
  if (!base.ok) return base;

  const bareHost = stripBrackets(base.url.hostname);

  // Test-only loopback allowlist bypasses private-IP rejection and DNS resolution.
  if (testAllowedLoopbackOrigins !== undefined && testAllowedLoopbackOrigins.has(base.origin)) {
    const ipFamily = isIP(bareHost);
    if (ipFamily === 4 || ipFamily === 6) {
      return {
        ok: true,
        url: base.url,
        origin: base.origin,
        addresses: [{ address: bareHost, family: ipFamily }],
        isTestAllowedOrigin: true,
      };
    }
  }

  // Literal public IPv4 or IPv6 needs no DNS lookup; pin directly to itself.
  const literalFamily = isIP(bareHost);
  if (literalFamily === 4 || literalFamily === 6) {
    if (isBlockedIpAddress(bareHost)) {
      return {
        ok: false,
        error: "BYOK endpoint cannot target localhost, loopback, link-local, or private network addresses.",
      };
    }
    return {
      ok: true,
      url: base.url,
      origin: base.origin,
      addresses: [{ address: bareHost, family: literalFamily }],
      isTestAllowedOrigin: false,
    };
  }

  const lookupFn = lookupOverride ?? testByokDnsLookup ?? defaultDnsLookup;
  let records: readonly { address: string; family: number }[];
  try {
    records = await lookupFn(base.url.hostname, { all: true });
  } catch {
    return { ok: false, error: "BYOK endpoint hostname could not be resolved." };
  }

  if (!Array.isArray(records) || records.length === 0) {
    return { ok: false, error: "BYOK endpoint hostname resolved to no IP addresses." };
  }

  const seen = new Set<string>();
  const vetted: ResolvedAddress[] = [];
  for (const record of records) {
    if (typeof record?.address !== "string" || record.address.trim().length === 0) {
      return { ok: false, error: "BYOK endpoint hostname resolved to an invalid IP address." };
    }
    const addr = record.address.trim();
    if (addr.includes("%") || isBlockedIpAddress(addr)) {
      return {
        ok: false,
        error: "BYOK endpoint cannot target localhost, loopback, link-local, or private network addresses.",
      };
    }
    const family = isIP(addr);
    if (family !== 4 && family !== 6) {
      return { ok: false, error: "BYOK endpoint hostname resolved to an invalid IP address." };
    }
    const key = `${family}:${addr}`;
    if (!seen.has(key)) {
      seen.add(key);
      vetted.push({ address: addr, family });
    }
  }

  if (vetted.length === 0) {
    return { ok: false, error: "BYOK endpoint hostname resolved to no IP addresses." };
  }

  return {
    ok: true,
    url: base.url,
    origin: base.origin,
    addresses: vetted,
    isTestAllowedOrigin: false,
  };
}

/**
 * Builds a Node `net.connect` / `http.request` `lookup` callback pinned strictly
 * to the vetted IP addresses returned by `validateByokEndpointWithDns`.
 * Handles both `options.all === true` (Node 20+/22+ Happy Eyeballs) and
 * single-address mode (Node 18).
 */
export function createPinnedLookup(
  expectedHostname: string,
  addresses: readonly ResolvedAddress[],
): NonNullable<HttpRequestOptions["lookup"]> {
  const normalizedExpected = stripBrackets(expectedHostname).toLowerCase();

  const pinned = (
    hostname: string,
    optionsOrCallback: unknown,
    maybeCallback?: unknown,
  ): void => {
    const callback = (
      typeof optionsOrCallback === "function" ? optionsOrCallback : maybeCallback
    ) as (
      err: NodeJS.ErrnoException | null,
      address?: string | readonly { address: string; family: number }[],
      family?: number,
    ) => void;
    const options = (
      typeof optionsOrCallback === "object" && optionsOrCallback !== null
        ? optionsOrCallback
        : {}
    ) as { all?: boolean; family?: number };

    const normalizedRequested = stripBrackets(hostname).toLowerCase();
    if (normalizedRequested !== normalizedExpected) {
      queueMicrotask(() => {
        const err = new Error(`Refused unexpected DNS lookup for "${hostname}" (expected "${expectedHostname}").`) as NodeJS.ErrnoException;
        err.code = "ENOTFOUND";
        callback(err);
      });
      return;
    }

    const filtered =
      options.family === 4 || options.family === 6
        ? addresses.filter((a) => a.family === options.family)
        : addresses;
    const chosen = filtered.length > 0 ? filtered : addresses;

    if (chosen.length === 0) {
      queueMicrotask(() => {
        const err = new Error(`No pinned IP addresses available for "${hostname}".`) as NodeJS.ErrnoException;
        err.code = "ENOTFOUND";
        callback(err);
      });
      return;
    }

    queueMicrotask(() => {
      if (options.all === true) {
        callback(null, chosen.map((a) => ({ address: a.address, family: a.family })));
      } else {
        callback(null, chosen[0]!.address, chosen[0]!.family);
      }
    });
  };

  return pinned as unknown as NonNullable<HttpRequestOptions["lookup"]>;
}

/**
 * Performs an outbound HTTP/HTTPS request pinned strictly to the already-validated
 * IP addresses from `validateByokEndpointWithDns`. Preserves the original `Host`
 * header, TLS SNI (`servername`), and full TLS certificate verification, while
 * rejecting all 3xx redirects (`redirect: "error"` semantics).
 */
export function fetchPinnedByok(
  validated: ValidatedByokEndpoint,
  init: PinnedByokFetchInit = {},
): Promise<Response> {
  if (init.redirect !== undefined && init.redirect !== "error") {
    return Promise.reject(new InvalidByokEndpointError("BYOK requests must use redirect: \"error\"."));
  }
  if (init.signal?.aborted) {
    const reason: unknown = init.signal.reason;
    return Promise.reject(reason instanceof Error ? reason : new Error("The operation was aborted."));
  }

  const isHttps = validated.url.protocol === "https:";
  if (!isHttps && !validated.isTestAllowedOrigin) {
    return Promise.reject(new InvalidByokEndpointError("BYOK endpoint must use https://."));
  }

  const headers: Record<string, string> = { ...(init.headers ?? {}) };
  const bodyBuffer = typeof init.body === "string" ? Buffer.from(init.body, "utf8") : undefined;
  if (bodyBuffer !== undefined) {
    const hasContentLength = Object.keys(headers).some((k) => k.toLowerCase() === "content-length");
    if (!hasContentLength) {
      headers["Content-Length"] = String(bodyBuffer.byteLength);
    }
  }

  const requestFn = isHttps ? httpsRequest : httpRequest;
  const lookup = createPinnedLookup(validated.url.hostname, validated.addresses);

  return new Promise<Response>((resolve, reject) => {
    let settled = false;
    const finishReject = (err: unknown): void => {
      if (settled) return;
      settled = true;
      if (init.signal?.aborted) {
        const reason: unknown = init.signal.reason;
        reject(reason instanceof Error ? reason : err);
      } else {
        reject(err);
      }
    };

    const req = requestFn(
      validated.url,
      {
        method: init.method ?? "GET",
        headers,
        signal: init.signal,
        agent: false,
        lookup,
      },
      (res) => {
        const status = res.statusCode ?? 0;
        if (status >= 300 && status < 400) {
          res.resume();
          res.destroy();
          finishReject(new TypeError("BYOK endpoint redirect is not allowed."));
          return;
        }

        const chunks: Buffer[] = [];
        res.on("data", (chunk: Buffer | string) => {
          chunks.push(typeof chunk === "string" ? Buffer.from(chunk) : chunk);
        });
        res.on("error", finishReject);
        res.on("end", () => {
          if (settled) return;
          settled = true;
          const responseHeaders = new Headers();
          for (const [key, value] of Object.entries(res.headers)) {
            if (Array.isArray(value)) {
              for (const item of value) responseHeaders.append(key, item);
            } else if (typeof value === "string") {
              responseHeaders.append(key, value);
            }
          }
          const nullBodyStatus = status === 204 || status === 205 || status === 304;
          const responseBody = nullBodyStatus ? null : Buffer.concat(chunks);
          resolve(
            new Response(responseBody, {
              status,
              statusText: res.statusMessage ?? "",
              headers: responseHeaders,
            }),
          );
        });
      },
    );

    req.on("error", finishReject);
    if (bodyBuffer !== undefined) {
      req.end(bodyBuffer);
    } else {
      req.end();
    }
  });
}

/**
 * Convenience helper that validates an endpoint with DNS and executes a pinned
 * outbound request with `redirect: "error"`.
 */
export async function safeByokFetch(
  endpoint: string,
  init: PinnedByokFetchInit = {},
  lookupOverride?: DnsLookupFn,
): Promise<Response> {
  const validated = await validateByokEndpointWithDns(endpoint, lookupOverride);
  if (!validated.ok) {
    throw new InvalidByokEndpointError(validated.error);
  }
  return fetchPinnedByok(validated, { ...init, redirect: "error" });
}

/**
 * Strict OpenRouter host check: returns true ONLY when `endpoint` parses as
 * an `https:` URL with exact hostname `openrouter.ai` and no embedded credentials.
 */
export function isOpenRouterEndpoint(endpoint: string): boolean {
  const trimmed = endpoint.trim();
  if (trimmed.length === 0) return false;
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return false;
  }
  return (
    parsed.protocol === "https:" &&
    parsed.hostname.toLowerCase() === "openrouter.ai" &&
    parsed.username.length === 0 &&
    parsed.password.length === 0
  );
}

/**
 * Normalizes an endpoint to its lowercase origin for key-rotation comparison.
 * Returns "" for empty endpoints, or the trimmed string if unparseable.
 */
export function normalizedEndpointOrigin(endpoint: string): string {
  const trimmed = endpoint.trim();
  if (trimmed.length === 0) return "";
  try {
    return new URL(trimmed).origin.toLowerCase();
  } catch {
    return trimmed;
  }
}
