import { checkCode } from "./stock-code.mjs";

export function splitPacket(packet) {
  const separator = packet.indexOf(":");
  if (separator === -1) throw new Error("Malformed label packet");
  return [checkCode(packet.slice(0, separator)), packet.slice(separator + 1)];
}
