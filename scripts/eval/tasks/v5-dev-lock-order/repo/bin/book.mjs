import { book } from "../src/book.mjs";
import { requestFromArgs } from "../src/request.mjs";

const [dir, ...args] = process.argv.slice(2);
console.log(JSON.stringify(book(dir, requestFromArgs(args))));
