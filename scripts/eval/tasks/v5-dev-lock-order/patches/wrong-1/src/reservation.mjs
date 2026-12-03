export function addReservation(registry, request) {
  const slots = new Map(registry.map((reservation) => [reservation.ring, reservation]));
  if (slots.has(request.ring)) throw new Error("Viewing ring already reserved");
  slots.set(request.ring, request);
  return [...slots.values()];
}
