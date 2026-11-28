const KEY = String.raw`(?:[A-Za-z0-9_-]+|"(?:[^"\\]|\\.)*"|'[^']*')`;
const KEY_PATH = String.raw`(${KEY})(?:\s*\.\s*(${KEY})(?:\s*\.\s*${KEY})*)?`;
const TABLE = new RegExp(String.raw`^\s*(\[\[?)\s*${KEY_PATH}\s*(\]\]?)\s*(?:#.*)?$`, "u");
const ASSIGNMENT = new RegExp(String.raw`^\s*${KEY_PATH}\s*=`, "u");
const TOKENS = /"""|'''|"(?:[^"\\]|\\.)*"|'[^']*'|#.*$|[\[\]{},]/gu;
const BASIC_KEY_ESCAPE = /\\(?:x([0-9A-Fa-f]{2})|u([0-9A-Fa-f]{4})|U([0-9A-Fa-f]{8})|.)/gu;
const BASIC_KEY_ESCAPE_CHARACTERS: Readonly<Record<string, string | undefined>> = {
  b: "\b",
  t: "\t",
  n: "\n",
  f: "\f",
  r: "\r",
  e: "\u001b",
  '"': '"',
  "\\": "\\",
};

function decodeKey(key: string | undefined): string | undefined {
  if (key?.startsWith("'")) return key.slice(1, -1);
  if (!key?.startsWith('"')) return key;
  return key.slice(1, -1).replace(BASIC_KEY_ESCAPE, (
    escape,
    byte: string | undefined,
    short: string | undefined,
    long: string | undefined,
  ) => {
    const hex = byte ?? short ?? long;
    if (hex === undefined) return BASIC_KEY_ESCAPE_CHARACTERS[escape[1]] ?? escape;
    const codePoint = Number.parseInt(hex, 16);
    // Retain malformed escapes so they cannot match a key name.
    if (codePoint > 0x10ffff || (codePoint >= 0xd800 && codePoint <= 0xdfff)) return escape;
    return String.fromCodePoint(codePoint);
  });
}

/** Detect inline hooks while allowing Codex's persisted trust and enablement state. */
export function detectCodexInlineHooksConflict(configTomlText: string): boolean {
  let multiline: '"""' | "'''" | undefined;
  let depth = 0;
  let scope: "root" | "hooks" | "other" = "root";
  let hasHooksTable = false;
  let hasHookState = false;
  let inlineHooks: "key" | "value" | undefined;
  let hasInlineState = false;

  for (const line of configTomlText.replace(/^\uFEFF/u, "").split(/\r?\n/u)) {
    let offset = 0;
    if (!multiline && depth === 0) {
      const table = TABLE.exec(line);
      if (table && table[1].length === table[4].length) {
        scope = "other";
        if (decodeKey(table[2]) === "hooks") {
          if (decodeKey(table[3]) === "state") {
            hasHookState = true;
          } else if (table[3] !== undefined || table[1] === "[[") {
            return true;
          } else {
            scope = "hooks";
            hasHooksTable = true;
          }
        }
        continue;
      }
      const assignment = ASSIGNMENT.exec(line);
      if (assignment && scope === "hooks") {
        if (decodeKey(assignment[1]) !== "state") return true;
        hasHookState = true;
      } else if (assignment && scope === "root" && decodeKey(assignment[1]) === "hooks") {
        if (assignment[2] === undefined) {
          const opening = /^\s*\{/u.exec(line.slice(assignment[0].length));
          if (!opening) return true;
          offset = assignment[0].length + opening[0].length;
          depth = 1;
          inlineHooks = "key";
          hasInlineState = false;
        } else if (decodeKey(assignment[2]) !== "state") {
          return true;
        }
      }
    }

    while (offset < line.length) {
      if (multiline) {
        const end = line.indexOf(multiline, offset);
        if (end === -1) break;
        offset = end + multiline.length;
        if (multiline === '"""' && /(?:^|[^\\])(?:\\\\)*\\$/u.test(line.slice(0, end))) {
          offset = end + 1;
          continue;
        }
        multiline = undefined;
        continue;
      }
      if (inlineHooks === "key" && depth === 1) {
        const key = ASSIGNMENT.exec(line.slice(offset));
        if (key) {
          if (decodeKey(key[1]) !== "state") return true;
          hasInlineState = true;
          inlineHooks = "value";
          offset += key[0].length;
        } else if (!/^\s*(?:[}#]|$)/u.test(line.slice(offset))) {
          return true;
        }
      }
      TOKENS.lastIndex = offset;
      const token = TOKENS.exec(line);
      if (!token || token[0].startsWith("#")) break;
      offset = TOKENS.lastIndex;
      switch (token[0]) {
        case '"""':
        case "'''":
          multiline = token[0];
          break;
        case "[":
        case "{":
          depth++;
          break;
        case "]":
        case "}":
          depth = Math.max(0, depth - 1);
          if (inlineHooks !== undefined && depth === 0) {
            if (!hasInlineState) return true;
            inlineHooks = undefined;
          }
          break;
        case ",":
          if (inlineHooks !== undefined && depth === 1) inlineHooks = "key";
          break;
      }
    }
  }
  return inlineHooks !== undefined || (hasHooksTable && !hasHookState);
}

/** Build the manual notify entry without reading or writing Codex configuration. */
export function codexNotifySnippet(argv: readonly string[]): string {
  return `notify = [${argv.map((arg) => JSON.stringify(arg).replace(/\u007f/gu, "\\u007f")).join(", ")}]`;
}
