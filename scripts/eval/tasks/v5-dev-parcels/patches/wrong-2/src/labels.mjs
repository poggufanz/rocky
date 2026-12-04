import { billableKg } from "./weight.mjs";

export function labelFor(parcel) {
  return { id: String(parcel.id), kg: Math.round(billableKg(parcel.grams)) };
}
