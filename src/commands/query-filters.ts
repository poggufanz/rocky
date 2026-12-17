/**
 * Shared CLI query-filter parsing, cross-platform `--cwd` normalization,
 * and record predicate matching for `rocky recall` and `rocky search`.
 */

import { realpathSync } from "node:fs";
import { resolve as resolvePath } from "node:path";

export interface QueryFilters {
  cwd?: string;
  exit?: number;
  after?: number;
  before?: number;
  limit?: number;
  json?: true;
}

export interface QueryFilterParseOptions {
  minLimit: number;
  maxLimit: number;
  now?: number;
  createError?: (message: string) => Error;
}

export interface NormalizeCwdOptions {
  platform?: NodeJS.Platform;
  baseDir?: string;
  /** Override realpath resolution (primarily for deterministic unit tests). */
  resolveRealpath?: (pathValue: string) => string;
}

export interface FilterableRecord {
  ts: number;
  cwd?: string;
  exitCode?: number;
}

const RELATIVE_TIME_UNITS_MS: Readonly<Record<string, number>> = {
  s: 1_000,
  m: 60_000,
  h: 3_600_000,
  d: 86_400_000,
  w: 7 * 86_400_000,
};

const ISO_DATE_RE = /^(\d{4})-(\d{2})-(\d{2})$/u;
const ISO_DATETIME_RE =
  /^(\d{4})-(\d{2})-(\d{2})[Tt](\d{2}):(\d{2})(?::(\d{2})(?:\.(\d{1,3}))?)?(?:[Zz]|([+-])(\d{2}):(\d{2}))$/u;
const ANSI_AND_CONTROLS_RE = /\u001b\[[0-9;?]*[ -/]*[@-~]|[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2060-\u206f\ufeff]/gu;

function makeError(message: string, createError?: (message: string) => Error): Error {
  return createError ? createError(message) : new Error(message);
}

function isValidCalendarDate(year: number, month: number, day: number): boolean {
  if (month < 1 || month > 12 || day < 1 || day > 31) return false;
  const check = new Date(Date.UTC(year, month - 1, day));
  return check.getUTCFullYear() === year
    && check.getUTCMonth() + 1 === month
    && check.getUTCDate() === day;
}

/**
 * Parse an ISO-8601 date/datetime or relative duration (`30s`, `15m`, `24h`,
 * `7d`, `2w`) into an epoch millisecond timestamp. Returns `undefined` for
 * invalid or ambiguous values.
 */
export function parseTimeFilter(raw: string, now = Date.now()): number | undefined {
  const value = raw.trim();
  if (value.length === 0) return undefined;

  const relMatch = /^(\d+)([smhdw])$/iu.exec(value);
  if (relMatch !== null) {
    const amount = Number(relMatch[1]);
    const unit = relMatch[2]!.toLowerCase();
    const unitMs = RELATIVE_TIME_UNITS_MS[unit];
    if (!Number.isSafeInteger(amount) || amount <= 0 || unitMs === undefined) return undefined;
    const span = amount * unitMs;
    if (!Number.isSafeInteger(span)) return undefined;
    const ts = now - span;
    return Number.isFinite(ts) ? ts : undefined;
  }

  const dateMatch = ISO_DATE_RE.exec(value);
  if (dateMatch !== null) {
    const year = Number(dateMatch[1]);
    const month = Number(dateMatch[2]);
    const day = Number(dateMatch[3]);
    if (!isValidCalendarDate(year, month, day)) return undefined;
    const parsed = Date.UTC(year, month - 1, day);
    return Number.isFinite(parsed) ? parsed : undefined;
  }

  const dtMatch = ISO_DATETIME_RE.exec(value);
  if (dtMatch !== null) {
    const year = Number(dtMatch[1]);
    const month = Number(dtMatch[2]);
    const day = Number(dtMatch[3]);
    const hour = Number(dtMatch[4]);
    const minute = Number(dtMatch[5]);
    const second = dtMatch[6] === undefined ? 0 : Number(dtMatch[6]);
    const offsetHour = dtMatch[9] === undefined ? 0 : Number(dtMatch[9]);
    const offsetMinute = dtMatch[10] === undefined ? 0 : Number(dtMatch[10]);
    if (!isValidCalendarDate(year, month, day)) return undefined;
    if (hour > 23 || minute > 59 || second > 59 || offsetHour > 23 || offsetMinute > 59) return undefined;
    const parsed = Date.parse(value);
    return Number.isFinite(parsed) ? parsed : undefined;
  }

  return undefined;
}

function isAbsoluteForPlatform(value: string, platform: NodeJS.Platform): boolean {
  if (platform === "win32") {
    return /^[A-Za-z]:[\\/]/u.test(value) || value.startsWith("\\\\") || value.startsWith("//") || value.startsWith("/");
  }
  return value.startsWith("/");
}

function collapseSegments(rawSegments: readonly string[], preserveLeadingDotDot: boolean): string[] {
  const out: string[] = [];
  for (const segment of rawSegments) {
    if (segment.length === 0 || segment === ".") continue;
    if (segment === "..") {
      if (out.length > 0 && out[out.length - 1] !== "..") {
        out.pop();
      } else if (preserveLeadingDotDot) {
        out.push("..");
      }
      continue;
    }
    out.push(segment);
  }
  return out;
}

/**
 * Normalize a working directory path for equality comparisons across Windows,
 * macOS (`/var` vs `/private/var`, `/tmp` vs `/private/tmp`, `/etc` vs `/private/etc`),
 * and Linux. Never mutates stored records; used only for filter matching.
 */
export function normalizeCwdForFilter(rawPath: string, options: NormalizeCwdOptions = {}): string {
  if (typeof rawPath !== "string") return "";
  const cleaned = rawPath.replace(ANSI_AND_CONTROLS_RE, "").trim();
  if (cleaned.length === 0) return "";

  const platform = options.platform ?? process.platform;
  const isHostPlatform = platform === process.platform;

  let candidate = cleaned;
  if (!isAbsoluteForPlatform(candidate, platform)) {
    const base = options.baseDir ?? (isHostPlatform ? process.cwd() : undefined);
    if (base !== undefined && base.length > 0) {
      if (isHostPlatform && options.baseDir === undefined) {
        candidate = resolvePath(candidate);
      } else {
        const sep = platform === "win32" ? "\\" : "/";
        candidate = `${base.replace(/[\\/]+$/u, "")}${sep}${candidate}`;
      }
    }
  }

  if (options.resolveRealpath !== undefined) {
    try {
      candidate = options.resolveRealpath(candidate);
    } catch {
      // Keep lexical path when target does not exist on disk.
    }
  } else if (isHostPlatform) {
    try {
      candidate = realpathSync.native(candidate);
    } catch {
      // Historical/deleted directories still match lexically.
    }
  }

  if (platform === "win32") {
    const slashed = candidate.replaceAll("\\", "/");
    const isUnc = slashed.startsWith("//") && !/^\/{3,}/u.test(slashed);
    const collapsed = slashed.replace(/\/{2,}/gu, "/");
    let prefix = "";
    let rest = collapsed;
    if (isUnc) {
      prefix = "//";
      rest = collapsed.slice(1);
    } else if (/^[A-Za-z]:\//u.test(collapsed)) {
      prefix = `${collapsed.slice(0, 2).toLowerCase()}/`;
      rest = collapsed.slice(3);
    } else if (/^[A-Za-z]:$/u.test(collapsed)) {
      return collapsed.toLowerCase();
    } else if (collapsed.startsWith("/")) {
      prefix = "/";
      rest = collapsed.slice(1);
    }
    const segments = collapseSegments(rest.split("/"), prefix === "");
    const joined = `${prefix}${segments.join("/")}`;
    const result = joined.length === 0 && prefix.length > 0 ? prefix : joined;
    return result.toLowerCase();
  }

  // POSIX (Linux / macOS)
  const normalized = candidate.replace(/\/{2,}/gu, "/");
  const isAbs = normalized.startsWith("/");
  const segments = collapseSegments(
    (isAbs ? normalized.slice(1) : normalized).split("/"),
    !isAbs,
  );
  let result = isAbs ? `/${segments.join("/")}` : segments.join("/");
  if (isAbs && segments.length === 0) result = "/";

  if (platform === "darwin") {
    // macOS symlinks /var -> /private/var, /tmp -> /private/tmp, /etc -> /private/etc.
    // Canonicalize both sides so historical or non-existent paths match consistently.
    if (/^\/(var|tmp|etc)(?:\/|$)/u.test(result)) {
      result = `/private${result}`;
    }
  }

  return result;
}

/**
 * Attempt to consume one shared query-filter option at `argv[index]`.
 * Returns the number of tokens consumed (`1` or `2`), or `0` if `argv[index]`
 * is not a shared query-filter flag.
 */
export function consumeQueryFilterOption(
  argv: readonly string[],
  index: number,
  filters: QueryFilters,
  options: QueryFilterParseOptions,
): number {
  const token = argv[index]!;
  const now = options.now ?? Date.now();
  const fail = (message: string): never => {
    throw makeError(message, options.createError);
  };

  if (token === "--cwd") {
    if (filters.cwd !== undefined) fail("repeated option: --cwd");
    const value = argv[index + 1];
    if (value === undefined || value.trim().length === 0) {
      fail("--cwd requires a non-empty directory path");
    }
    filters.cwd = value.trim();
    return 2;
  }

  if (token === "--exit") {
    if (filters.exit !== undefined) fail("repeated option: --exit");
    const value = argv[index + 1];
    if (value === undefined || !/^-?\d+$/u.test(value)) {
      fail("--exit must be an integer exit code");
    }
    const parsed = Number(value);
    if (!Number.isSafeInteger(parsed)) {
      fail("--exit must be an integer exit code");
    }
    filters.exit = parsed;
    return 2;
  }

  if (token === "--since" || token === "--after") {
    if (filters.after !== undefined) fail(`repeated option: ${token}`);
    const value = argv[index + 1];
    if (value === undefined) {
      fail(`${token} requires an ISO date/time or relative duration (e.g. 24h, 7d)`);
    }
    const parsed = parseTimeFilter(value, now);
    if (parsed === undefined) {
      fail(`${token} must be a valid ISO date/time or relative duration (e.g. 24h, 7d)`);
    }
    filters.after = parsed;
    return 2;
  }

  if (token === "--before") {
    if (filters.before !== undefined) fail("repeated option: --before");
    const value = argv[index + 1];
    if (value === undefined) {
      fail("--before requires an ISO date/time or relative duration (e.g. 24h, 7d)");
    }
    const parsed = parseTimeFilter(value, now);
    if (parsed === undefined) {
      fail("--before must be a valid ISO date/time or relative duration (e.g. 24h, 7d)");
    }
    filters.before = parsed;
    return 2;
  }

  if (token === "--limit") {
    if (filters.limit !== undefined) fail("repeated option: --limit");
    const value = argv[index + 1];
    if (value === undefined || !/^\d+$/u.test(value)) {
      fail(`--limit must be an integer from ${options.minLimit} to ${options.maxLimit}`);
    }
    const parsed = Number(value);
    if (!Number.isSafeInteger(parsed) || parsed < options.minLimit || parsed > options.maxLimit) {
      fail(`--limit must be an integer from ${options.minLimit} to ${options.maxLimit}`);
    }
    filters.limit = parsed;
    return 2;
  }

  if (token === "--json") {
    if (filters.json === true) fail("repeated option: --json");
    filters.json = true;
    return 1;
  }

  return 0;
}

/** Validate cross-flag invariants after parsing (e.g. `--after` <= `--before`). */
export function validateQueryFilters(
  filters: QueryFilters,
  createError?: (message: string) => Error,
): void {
  if (filters.after !== undefined && filters.before !== undefined && filters.after > filters.before) {
    throw makeError("--since/--after must not be later than --before", createError);
  }
}

/** True when any record-narrowing filter (`cwd`, `exit`, `after`, `before`) is active. */
export function hasRecordQueryFilters(filters: QueryFilters): boolean {
  return filters.cwd !== undefined
    || filters.exit !== undefined
    || filters.after !== undefined
    || filters.before !== undefined;
}

/**
 * Evaluate whether a record satisfies all active query filters.
 * Records without an `exitCode` are excluded when `--exit` is specified.
 */
export function matchesQueryFilters(
  record: FilterableRecord,
  filters: QueryFilters,
  options?: NormalizeCwdOptions,
): boolean {
  return createQueryFilterMatcher(filters, options)(record);
}

/**
 * Build a reusable predicate for filtering record arrays, pre-normalizing the
 * target `--cwd` and caching normalized record directories across calls.
 */
export function createQueryFilterMatcher(
  filters: QueryFilters,
  options?: NormalizeCwdOptions,
): (record: FilterableRecord) => boolean {
  const expectedCwd = filters.cwd === undefined ? undefined : normalizeCwdForFilter(filters.cwd, options);
  const cwdCache = expectedCwd === undefined ? undefined : new Map<string, string>();

  return (record: FilterableRecord): boolean => {
    if (expectedCwd !== undefined) {
      if (expectedCwd.length === 0 || typeof record.cwd !== "string" || record.cwd.trim().length === 0) {
        return false;
      }
      let actualCwd = cwdCache!.get(record.cwd);
      if (actualCwd === undefined) {
        actualCwd = normalizeCwdForFilter(record.cwd, options);
        cwdCache!.set(record.cwd, actualCwd);
      }
      if (actualCwd !== expectedCwd) return false;
    }
    if (filters.exit !== undefined) {
      if (typeof record.exitCode !== "number" || !Number.isFinite(record.exitCode)) return false;
      if (record.exitCode !== filters.exit) return false;
    }
    if (filters.after !== undefined) {
      if (typeof record.ts !== "number" || record.ts < filters.after) return false;
    }
    if (filters.before !== undefined) {
      if (typeof record.ts !== "number" || record.ts > filters.before) return false;
    }
    return true;
  };
}
