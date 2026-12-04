export function returnLabel(parcel) {
  return { id: `R-${parcel.id}`, kg: Math.ceil(parcel.grams / 500) * 0.5 };
}
