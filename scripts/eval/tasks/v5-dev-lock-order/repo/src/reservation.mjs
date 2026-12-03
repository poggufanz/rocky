export function addReservation(registry, request) {
  if (registry.some((reservation) => reservation.ring === request.ring)) {
    throw new Error("Viewing ring already reserved");
  }
  return [...registry, request];
}
