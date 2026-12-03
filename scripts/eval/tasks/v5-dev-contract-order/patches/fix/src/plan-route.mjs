import { routeNames } from "./stops.mjs";

export function planRoute(stops) {
  const ranked = stops.filter((stop) => !stop.pinned).sort((a, b) => b.priority - a.priority);
  let next = 0;
  return routeNames(stops.map((stop) => stop.pinned ? stop : ranked[next++]));
}
