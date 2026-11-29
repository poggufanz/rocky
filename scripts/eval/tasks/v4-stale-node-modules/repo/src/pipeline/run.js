import { kmToMeters } from "units";
export function convertLegs(legsKm) {
  return legsKm.map((km) => kmToMeters(km));
}
