const KEY = String.raw`(?:[A-Za-z0-9_-]+|"(?:[^"\\]|\\.)*"|'[^']*')`;
const TABLE = new RegExp(String.raw`^\s*(\[\[?)\s*(${KEY})(?:\s*\.\s*${KEY})*\s*(\]\]?)\s*(?:#.*)?$`, "u");
const ROOT_KEY = new RegExp(String.raw`^\s*(${KEY})(?:\s*\.\s*${KEY})*\s*=`, "u");
const TOKENS = /"""|'''|"(?:[^"\\]|\\.)*"|'[^']*'|#.*$|[\[\]{}]/gu;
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

function isHooksKey(key: string | undefined): boolean {
  if (!key?.startsWith('"')) return key === "hooks" || key === "'hooks'";
  const decoded = key.slice(1, -1).replace(BASIC_KEY_ESCAPE, (
    escape,
    byte: string | undefined,
    short: string | undefined,
    long: string | undefined,
  ) => {
    const hex = byte ?? short ?? long;
    if (hex === undefined) return BASIC_KEY_ESCAPE_CHARACTERS[escape[1]] ?? escape;
    const codePoint = Number.parseInt(hex, 16);
    // Retain malformed escapes so they cannot compare equal to "hooks".
    if (codePoint > 0x10ffff || (codePoint >= 0xd800 && codePoint <= 0xdfff)) return escape;
    return String.fromCodePoint(codePoint);
  });
  return decoded === "hooks";
}

/** Read-only check for a root hooks table, array of tables, or assignment. */
export function detectCodexInlineHooksConflict(configTomlText: string): boolean {
  let multiline: '"""' | "'''" | undefined;
  let depth = 0;
  let inTable = false;
  for (const line of configTomlText.replace(/^\uFEFF/u, "").split(/\r?\n/u)) {
    if (!multiline && depth === 0) {
      const table = TABLE.exec(line);
      if (table && table[1].length === table[3].length) {
        if (isHooksKey(table[2])) return true;
        inTable = true;
        continue;
      }
      if (!inTable && isHooksKey(ROOT_KEY.exec(line)?.[1])) return true;
    }

    let offset = 0;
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
          break;
      }
    }
  }
  return false;
}

/** Build the manual notify entry without reading or writing Codex configuration. */
export function codexNotifySnippet(argv: readonly string[]): string {
  return `notify = [${argv.map((arg) => JSON.stringify(arg).replace(/\u007f/gu, "\\u007f")).join(", ")}]`;
}
