export async function formatSeconds(sec) {
  const clock = globalThis.__clock ?? (await import("./clock.js"));
  return clock.formatSeconds(sec);
}
