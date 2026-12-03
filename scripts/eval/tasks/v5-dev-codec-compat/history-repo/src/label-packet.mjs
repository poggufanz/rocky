import { cleanCaption } from "./caption.mjs";
import { escapeComponent } from "./escape.mjs";
import { splitPacket } from "./packet-parts.mjs";

export function encodeLabel(code, caption) {
  return code + ":" + escapeComponent(cleanCaption(caption));
}

export function decodeLabel(packet) {
  const [code, caption] = splitPacket(packet);
  return { code, caption: decodeURIComponent(caption) };
}
