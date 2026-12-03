import { scanPriority } from "./scan-priority.mjs";
import { departureProfile } from "./profile.mjs";
import { routeNames } from "./stops.mjs";

export function previewRoute(stops) {
  const direction = departureProfile().direction === "descending" ? -1 : 1;
  return routeNames([...stops].sort((a, b) => direction * (scanPriority(a) - scanPriority(b))));
}
