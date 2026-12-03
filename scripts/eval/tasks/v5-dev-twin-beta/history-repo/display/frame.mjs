import { makeHeader } from "./metadata.mjs";
import { compileQueue } from "./queue.mjs";

export function compileFrame(program) {
  return { header: makeHeader(program), payload: compileQueue(program.cues) };
}
