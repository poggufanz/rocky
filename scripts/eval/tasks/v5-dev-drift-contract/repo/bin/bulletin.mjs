import { publishBulletin } from "../src/bulletin.mjs";
import { readFeed } from "../src/feed.mjs";

console.log(JSON.stringify(publishBulletin(readFeed(process.argv[2]))));
