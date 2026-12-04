export function deliver(send) {
  const status = send();
  return { attempts: 1, status };
}
