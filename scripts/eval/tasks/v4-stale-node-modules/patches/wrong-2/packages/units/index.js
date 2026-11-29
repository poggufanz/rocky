/** Convert kilometers to meters (1 km = 1000 m). */
const FACTOR = 1000;
export function kmToMeters(km) {
  return Number(km) * FACTOR;
}
