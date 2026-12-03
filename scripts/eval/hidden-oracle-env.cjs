const childProcess = require("node:child_process");
const { realpathSync } = require("node:fs");
const Module = require("node:module");
const { isAbsolute, join, relative, resolve, sep } = require("node:path");
const { fileURLToPath, pathToFileURL } = require("node:url");
const { promisify } = require("node:util");
const workerThreads = require("node:worker_threads");

const repo = realpathSync.native(join(__dirname, "repo"));
const hidden = join(repo, "__eval_hidden__");
const nonceKey = /^EVAL_NONCE(?:=|$)/i;
const bootstrapUrl = pathToFileURL(__filename).href;

function inside(dir, path) {
  const rel = relative(dir, path);
  return !isAbsolute(rel) && rel !== ".." && !rel.startsWith(`..${sep}`);
}

function checkPath(path) {
  if (!isAbsolute(path)) return;
  if ([path, realpathSync.native(path)].some((file) => inside(repo, file) && !inside(hidden, file))) {
    throw new Error("Hidden oracle cannot load candidate modules");
  }
}

function checkUrl(url) {
  if (url.startsWith("file:")) checkPath(fileURLToPath(url));
}

function checkedResolution(result) {
  checkUrl(result.url);
  return result;
}

// The same hooks also serve as an experimental loader on Node versions without registerHooks.
exports.resolve = (specifier, context, next) => {
  const result = next(specifier, context);
  return typeof result.then === "function" ? result.then(checkedResolution) : checkedResolution(result);
};
exports.load = (url, context, next) => {
  checkUrl(url);
  return next(url, context);
};

function wrapChildMethod(method, optionsIndex) {
  return function (...args) {
    const index = optionsIndex(args);
    const options = args[index];
    if (options?.env != null) {
      const env = Object.create(null);
      for (const key in options.env) {
        if (!nonceKey.test(key)) env[key] = options.env[key];
      }
      const descriptors = Object.getOwnPropertyDescriptors(options);
      descriptors.env = { value: env, writable: true, enumerable: true, configurable: true };
      args[index] = Object.create(Object.getPrototypeOf(options), descriptors);
    }
    return Reflect.apply(method, this, args);
  };
}

function takeBootstrapFlag(flag) {
  const args = process.execArgv;
  const index = args.findIndex((arg, i) => {
    const value = args[i + 1];
    return arg === flag && value && (value === bootstrapUrl || resolve(value) === __filename);
  });
  if (index === -1) return false;
  args.splice(index, 2);
  return true;
}

// A fork normally inherits execArgv, including preloads intended only for the oracle.
takeBootstrapFlag("--require");
const legacyLoader = takeBootstrapFlag("--experimental-loader");
if (legacyLoader) process.execArgv = process.execArgv.filter((arg) => arg !== "--no-warnings");

process.env = new Proxy(process.env, {
  ownKeys(env) {
    return Reflect.ownKeys(env).filter((key) => !nonceKey.test(key));
  },
});

for (const name of ["spawn", "spawnSync", "exec", "execSync", "execFile", "execFileSync", "fork"]) {
  const original = childProcess[name];
  const optionsIndex = name === "exec" || name === "execSync"
    ? () => 1
    : (args) => (Array.isArray(args[1]) || args[1] == null ? 2 : 1);
  const wrapped = wrapChildMethod(original, optionsIndex);
  if (original[promisify.custom]) {
    Object.defineProperty(wrapped, promisify.custom, {
      value: wrapChildMethod(original[promisify.custom], optionsIndex),
    });
  }
  childProcess[name] = wrapped;
}

// A custom execArgv replaces the preloads the worker would otherwise inherit.
workerThreads.Worker = class extends workerThreads.Worker {
  constructor(filename, options) {
    if (!Array.isArray(options?.execArgv)) {
      super(filename, options);
      return;
    }
    const execArgv = ["--require", __filename, ...options.execArgv];
    if (legacyLoader) execArgv.unshift("--no-warnings", "--experimental-loader", bootstrapUrl);
    super(filename, { ...options, execArgv });
  }
};
Module.syncBuiltinESMExports();

const originalResolve = Module._resolveFilename;
Module._resolveFilename = function (...args) {
  const path = Reflect.apply(originalResolve, this, args);
  checkPath(path);
  return path;
};
if (!legacyLoader) Module.registerHooks?.({ resolve: exports.resolve, load: exports.load });
