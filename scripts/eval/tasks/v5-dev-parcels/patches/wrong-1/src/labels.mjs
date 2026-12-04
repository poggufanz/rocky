import { billableKg } from "./weight.mjs";

export function labelFor(parcel) {
  return { id: String(parcel.id), kg: Number(billableKg(parcel.grams).toFixed(1)) };
}
