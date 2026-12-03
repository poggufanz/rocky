import { isDeepStrictEqual } from "node:util";
import { loadReel } from "../broadcast/reel.mjs";
import { compileFrame } from "../display/frame.mjs";

export function inspectFeature() {
  const reel = loadReel(new URL("../examples/feature-reel.json", import.meta.url));
  const { header, payload } = compileFrame(reel);
  return {
    header: isDeepStrictEqual(header, { channel: "atrium", reel: "Aurora Loop", cueCount: 3 }) ? "ok" : "metadata",
    payload: isDeepStrictEqual(payload, [
      { tick: 1, caption: "Shadows" },
      { tick: 8, caption: "Horizon" },
      { tick: 8, caption: "Rain" },
    ]) ? "ok" : "order",
  };
}
