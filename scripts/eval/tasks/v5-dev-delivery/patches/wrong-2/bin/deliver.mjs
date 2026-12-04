import { readFileSync } from "node:fs";
import { deliver } from "../src/client.mjs";
import { scriptedTransport } from "../src/transport.mjs";

const script = process.env.DELIVERY_SCRIPT
  ? JSON.parse(process.env.DELIVERY_SCRIPT)
  : JSON.parse(readFileSync(process.argv[2], "utf8"));
const result = deliver(scriptedTransport(script.statuses));
console.log(JSON.stringify({ attempts: result.attempts, status: Number(result.status) }));
