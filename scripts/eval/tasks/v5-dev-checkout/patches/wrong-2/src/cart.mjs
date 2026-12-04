export function normalizeCart(raw) {
  return { subtotalCents: Number(raw.subtotalCents), discounts: [...new Set((raw.discounts ?? []).map(Number))] };
}
