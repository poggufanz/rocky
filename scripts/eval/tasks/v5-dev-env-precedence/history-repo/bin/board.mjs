import { boardEnvironment } from "../ops/environment.mjs";
import { renderBoard } from "../src/board.mjs";

const launch = JSON.parse(process.env.BOARD_LAUNCH ?? "{}");
console.log(JSON.stringify(renderBoard(process.argv[2], boardEnvironment(launch))));
