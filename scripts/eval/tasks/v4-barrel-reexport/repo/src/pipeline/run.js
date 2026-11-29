import { formatGreeting } from "../core/index.js";
export function renderGreetings(names) {
  return names.map((n) => formatGreeting(n));
}
