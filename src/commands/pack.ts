import {
  PackCommandError,
  addPack,
  availablePackIds,
  listPacks,
  removePack,
  summarizePacks,
} from "../core/packs.js";
import { detail, say } from "../ui/rocky.js";

const USAGE = "usage: rocky pack add <id> [--from <dir>] | list | remove <id>";

function usage(): number {
  say("The pack command needs add, list, or remove.");
  detail(USAGE);
  return 2;
}

function report(error: unknown): number {
  if (error instanceof PackCommandError) {
    say(error.message);
    if (error.detailLine !== undefined) detail(error.detailLine);
    return error.exitCode;
  }
  throw error;
}

interface AddRequest {
  id: string;
  from?: string;
}

function extractJsonFlag(args: readonly string[], allowFromValue: boolean): { json: boolean; rest: string[] } | undefined {
  let json = false;
  const rest: string[] = [];
  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i]!;
    const isFromValue = allowFromValue && i > 0 && args[i - 1] === "--from";
    if (arg === "--json" && !isFromValue) {
      if (json) return undefined;
      json = true;
      continue;
    }
    rest.push(arg);
  }
  return { json, rest };
}

function addRequest(args: readonly string[]): AddRequest | undefined {
  const id = args[0];
  if (id === undefined || id === "" || id.startsWith("--")) return undefined;
  if (args.length === 1) return { id };
  if (args.length === 3 && args[1] === "--from") {
    const from = args[2];
    if (from === undefined || from === "" || from.startsWith("--")) return undefined;
    return { id, from };
  }
  return undefined;
}

/** `rocky pack add <id> [--from <dir>] [--json] | list [--json] | remove <id> [--json]`. */
export async function packCommand(argv: readonly string[]): Promise<number> {
  const [subcommand, ...rawArgs] = argv;

  if (subcommand === "add") {
    const parsed = extractJsonFlag(rawArgs, true);
    if (parsed === undefined) return usage();
    const request = addRequest(parsed.rest);
    if (request === undefined) return usage();
    try {
      const installed = await addPack({
        id: request.id,
        ...(request.from === undefined ? {} : { from: request.from }),
        env: process.env,
      });
      if (parsed.json) {
        console.log(JSON.stringify({
          ok: true,
          id: installed.id,
          version: installed.version,
          pinned: installed.pinned,
          repaired: installed.repaired,
          packs: summarizePacks(process.env),
        }));
        return 0;
      }
      say(`Installed ${installed.id} ${installed.version}.`);
      if (installed.repaired) detail("installed.json was unreadable and was rebuilt.");
      if (!installed.pinned) detail("Unpinned development pack.");
      return 0;
    } catch (error) {
      return report(error);
    }
  }

  if (subcommand === "list") {
    const parsed = extractJsonFlag(rawArgs, false);
    if (parsed === undefined || parsed.rest.length !== 0) return usage();
    try {
      if (parsed.json) {
        console.log(JSON.stringify({ packs: summarizePacks(process.env) }));
        return 0;
      }
      const packs = listPacks(process.env);
      if (packs.length === 0) {
        say("No syntax packs installed.");
        detail(`Available: ${availablePackIds(process.env).join(", ")}.`);
        return 0;
      }
      say(`Installed syntax packs: ${packs.length}.`);
      for (const pack of packs) {
        detail(`${pack.id} ${pack.version} (${pack.pinned ? "pinned" : "unpinned"})`);
      }
      return 0;
    } catch (error) {
      return report(error);
    }
  }

  if (subcommand === "remove") {
    const parsed = extractJsonFlag(rawArgs, false);
    if (parsed === undefined) return usage();
    const id = parsed.rest[0];
    if (parsed.rest.length !== 1 || id === undefined || id === "" || id.startsWith("--")) return usage();
    try {
      const removed = removePack(id, process.env);
      if (parsed.json) {
        console.log(JSON.stringify({
          ok: true,
          id,
          removed,
          packs: summarizePacks(process.env),
        }));
        return 0;
      }
      say(removed ? `Removed ${id}.` : `Pack ${id} is not installed.`);
      return 0;
    } catch (error) {
      return report(error);
    }
  }

  return usage();
}
