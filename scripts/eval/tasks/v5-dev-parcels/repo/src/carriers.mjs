export const carriers = { postnl: { maxKg: 23 }, dhl: { maxKg: 31.5 } };
export function fits(carrier, kg) {
  return kg <= carriers[carrier].maxKg;
}
