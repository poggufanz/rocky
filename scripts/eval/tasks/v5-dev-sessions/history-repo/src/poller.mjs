import { setting } from "./config.mjs";
import { parseDuration } from "./duration.mjs";

export function nextPoll(nowMs) {
  return nowMs + parseDuration(setting("pollInterval"));
}
