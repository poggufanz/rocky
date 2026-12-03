import { encodeLabel, decodeLabel } from "../src/label-packet.mjs";
import { readRequest } from "../src/request.mjs";

const { operation, first, caption } = readRequest(process.argv.slice(2));
console.log(JSON.stringify(operation === "encode" ? encodeLabel(first, caption) : decodeLabel(first)));
