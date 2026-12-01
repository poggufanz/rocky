import {
  PackCommandError,
  addPack,
  availablePackIds,
  listPacks,
  removePack,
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

/** `rocky pack add <id> [--from <dir>] | list | remove <id>`. */
export async function packCommand(argv: readonly string[]): Promise<number> {
  const [subcommand, ...args] = argv;

  if (subcommand === "add") {
    const request = addRequest(args);
    if (request === undefined) return usage();
    try {
      const installed = await addPack({
        id: request.id,
        ...(request.from === undefined ? {} : { from: request.from }),
        env: process.env,
      });
      say(`Installed ${installed.id} ${installed.version}.`);
      if (installed.repaired) detail("installed.json was unreadable and was rebuilt.");
      if (!installed.pinned) detail("Unpinned development pack.");
      return 0;
    } catch (error) {
      return report(error);
    }
  }

  if (subcommand === "list") {
    if (args.length !== 0) return usage();
    try {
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
    const id = args[0];
    if (args.length !== 1 || id === undefined || id === "" || id.startsWith("--")) return usage();
    try {
      const removed = removePack(id, process.env);
      say(removed ? `Removed ${id}.` : `Pack ${id} is not installed.`);
      return 0;
    } catch (error) {
      return report(error);
    }
  }

  return usage();
}
