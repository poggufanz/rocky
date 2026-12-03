import { tileKey } from "../build/cache-key.mjs";
import { readArtifact, saveArtifact } from "../build/artifacts.mjs";
import { render } from "./render.mjs";

export function makePreview(cache, { tiles, palette }) {
  const key = tileKey([...tiles, palette.name]);
  const cached = readArtifact(cache, key);
  if (cached !== null) return cached;
  const preview = render(tiles, palette);
  saveArtifact(cache, key, preview);
  return preview;
}
