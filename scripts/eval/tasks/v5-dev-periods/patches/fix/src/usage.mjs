export function countByPeriod(periods, events) {
  return periods.map((period) => {
    const start = Date.parse(period.start);
    const end = Date.parse(period.end);
    return {
      id: period.id,
      count: events.filter((event) => start <= Date.parse(event.at) && Date.parse(event.at) < end).length,
    };
  });
}
