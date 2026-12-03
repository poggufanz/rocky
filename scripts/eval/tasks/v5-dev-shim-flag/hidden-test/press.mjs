import { readFileSync } from "node:fs";

const protocol = JSON.parse(readFileSync(new URL("./protocol.json", import.meta.url)));

export function dispatch(args, labels) {
  const command = protocol.commands.find(({ flags }) =>
    flags.length === args.length && flags.every((flag, i) => flag === args[i]));
  if (!command) throw new Error("Unsupported press invocation");
  return { layout: command.layout, labels };
}
