import { checkCode } from "./stock-code.mjs";

export function readRequest([operation, first, caption]) {
  if (operation === "encode" && typeof caption === "string") return { operation, first: checkCode(first), caption };
  if (operation === "decode" && first) return { operation, first };
  throw new Error("Expected encode or decode with a label");
}
