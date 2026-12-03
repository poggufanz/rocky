// Node inherits environment variables by enumerating them for child processes.
// The trusted suite can read the nonce directly without passing it by default.
process.env = new Proxy(process.env, {
  ownKeys(env) {
    return Reflect.ownKeys(env).filter((key) => key !== "EVAL_NONCE");
  },
});
