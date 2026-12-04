// Booking change notices (room moved, slot shortened).
export function changeNoticeAddress(member) {
  return member.emails.work ?? member.emails.personal;
}
