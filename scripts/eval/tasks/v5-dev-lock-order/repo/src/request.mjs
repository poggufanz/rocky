export function requestFromArgs([ring, guest]) {
  if (!ring || !guest?.trim()) throw new Error("A ring and guest are required");
  return { ring, guest: guest.trim() };
}
