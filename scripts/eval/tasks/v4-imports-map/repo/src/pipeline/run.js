import { toSlug } from "#slugify";
export function buildSlugs(titles) {
  return titles.map((t) => toSlug(t));
}
