export function billableKg(grams) {
  if (!Number.isFinite(grams) || grams <= 0) throw new Error("Parcel weight must be positive");
  return grams / 1000;
}
