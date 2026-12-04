import { setting } from "./config.mjs";
import { parseDuration } from "./duration.mjs";

export function sessionState(check) {
  const timeout = parseDuration(setting("idleTimeout", check.idleTimeout));
  return { expired: check.nowMs - check.lastSeenMs >= timeout };
}
