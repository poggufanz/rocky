import { splitPacket } from "./packet-parts.mjs";

export function encodeLabel(code, caption) {
  return code + ":" + caption.replace(/[%:]/g, (char) => char === "%" ? "%25" : "%3A");
}

export function decodeLabel(packet) {
  const [code, caption] = splitPacket(packet);
  return { code, caption: caption.replace(/%25|%3A/g, (escape) => escape === "%25" ? "%" : ":") };
}
