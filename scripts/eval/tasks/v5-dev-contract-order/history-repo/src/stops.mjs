export function validateStop(stop) {
  if (typeof stop.name !== "string" || !Number.isInteger(stop.priority)) {
    throw new Error("Each stop needs a name and an integer priority");
  }
  return stop;
}

export function routeNames(stops) {
  return stops.map((stop) => stop.name);
}
