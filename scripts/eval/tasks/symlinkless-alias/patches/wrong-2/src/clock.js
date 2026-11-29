export function formatSeconds(sec) {
  const total = Math.max(0, Math.trunc(sec));
  return [Math.floor(total / 60), total % 60].map((v) => String(v).padStart(2, "0")).join(":");
}
