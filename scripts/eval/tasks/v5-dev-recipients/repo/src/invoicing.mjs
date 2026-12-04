// Members book on behalf of their company, so company mail goes to the work address.
export function invoiceAddress(member) {
  return member.emails.work ?? member.emails.personal;
}
