// Seats are charged by activation day; bounds are epoch milliseconds from the billing calendar.
export function proratedSeats(startMs, endMs, seats) {
  return seats.filter((seat) => startMs <= seat.activatedMs && seat.activatedMs < endMs).length;
}
