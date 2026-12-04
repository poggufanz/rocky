export function normalizeCart(raw) {
  return { subtotalCents: Number(raw.subtotalCents), discounts: (raw.discounts ?? []).map(Number).sort((a, b) => b - a) };
}
