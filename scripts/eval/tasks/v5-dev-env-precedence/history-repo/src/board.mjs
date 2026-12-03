import { grid } from "./grid.mjs";
import { findScreen } from "./screens.mjs";

export function renderBoard(name, env) {
  const screen = findScreen(name);
  return { name, ...grid(Number(env.ROWS ?? screen.rows), Number(env.COLUMNS ?? screen.columns)) };
}
