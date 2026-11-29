import { toSlug } from "../core/slugify.js";
export function buildSlugs(titles) {
  return titles.map((t) => toSlug(t));
}
