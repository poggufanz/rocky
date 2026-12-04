import { readFileSync } from "node:fs";
import { reminderFor } from "../src/reminders.mjs";

const booking = process.env.REMINDER_BOOKING
  ? JSON.parse(process.env.REMINDER_BOOKING)
  : JSON.parse(readFileSync(process.argv[2], "utf8"));
console.log(JSON.stringify(reminderFor(booking)));
