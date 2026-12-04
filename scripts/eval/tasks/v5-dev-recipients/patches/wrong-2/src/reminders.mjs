import { recipient } from "./address.mjs";
import { normalizeMember } from "./members.mjs";

export function reminderFor(booking) {
  const members = booking.members.map(normalizeMember);
  return { room: booking.room, to: members.map(recipient).filter(Boolean) };
}
