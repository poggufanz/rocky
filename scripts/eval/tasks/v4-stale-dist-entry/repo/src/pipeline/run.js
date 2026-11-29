import { matchesPrefix } from "router-kit/matcher";
export function filterMatches(pairs) {
  return pairs.map(([t, p]) => matchesPrefix(t, p));
}
