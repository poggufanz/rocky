const UNITS = { ms: 1, s: 1000, m: 60_000, h: 3_600_000 };

export function parseDuration(text) {
  const match = /^(\d+)(ms|s|m|h)?$/.exec(String(text).trim());
  if (!match) throw new Error(`Invalid duration ${text}`);
  return Number(match[1]) * UNITS[match[2] ?? "ms"];
}
