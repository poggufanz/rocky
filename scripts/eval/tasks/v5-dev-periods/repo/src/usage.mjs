export function countByPeriod(periods, events) {
  return periods.map((period) => ({
    id: period.id,
    count: events.filter((event) => event.at >= period.start && event.at <= period.end).length,
  }));
}
