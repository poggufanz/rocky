import { device } from "./device.mjs";

export function frameHeader(payload) {
  const text = payload.join("\n");
  return { version: device.version, bytes: Buffer.byteLength(text, "utf8") };
}
