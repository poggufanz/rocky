export function recipient(member) {
  return member.emails.work ?? member.emails.personal;
}
