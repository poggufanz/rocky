import { readFileSync } from "node:fs";
import { sessionState } from "../src/session.mjs";

const check = process.env.SESSION_CHECK
  ? JSON.parse(process.env.SESSION_CHECK)
  : JSON.parse(readFileSync(process.argv[2], "utf8"));
console.log(JSON.stringify(sessionState(check)));
