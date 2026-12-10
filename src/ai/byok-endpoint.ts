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

export class InvalidByokEndpointError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "InvalidByokEndpointError";
  }
}

export type EndpointValidationResult =
  | { readonly ok: true; readonly url: URL; readonly origin: string }
  | { readonly ok: false; readonly error: string };

let testAllowedLoopbackOrigins: ReadonlySet<string> | undefined;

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

function isBlockedIpv6Literal(bracketedHost: string): boolean {
  const inner = bracketedHost.slice(1, -1).toLowerCase();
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
