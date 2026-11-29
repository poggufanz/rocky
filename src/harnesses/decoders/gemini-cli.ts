import { isAbsolute, resolve } from "node:path";
import { asFields, field, textField } from "../shared/field-extract.js";
import { createGeminiJsonDecoder } from "../shared/gemini-json-decoder.js";
import { exitCodeField, resultText, withExitEvidence, withShellSkip } from "../shared/tool-outcome.js";

export const geminiCliDecoder = createGeminiJsonDecoder({
  id: "gemini-cli",
  readOutcome(record, event, shellTool) {
    const input = asFields(field(record, "tool_input"));
    const result = asFields(field(record, "tool_response"));
    if (input === undefined || result === undefined) return undefined;
    const cwd = textField(record, 4096, "cwd");
    const failed = field(result, "error") != null || event === "PostToolUseFailure";
    if (!shellTool) {
      const tool = textField(record, 256, "tool_name", "toolName");
      const path = textField(input, 1024, "file_path");
      if ((tool !== "write_file" && tool !== "replace") || path === undefined || /\p{Cc}/u.test(path)) return undefined;
      const completed = !failed && resultText(field(result, "llmContent")) !== undefined;
      return { cwd, exitCodeSource: "unknown", isError: failed, edits: completed ? [{ path }] : [] };
    }

    const command = textField(input, 32_768, "command");
    if (command === undefined || cwd === undefined || !isAbsolute(cwd) || /\p{Cc}/u.test(cwd)) return undefined;
    const directory = field(input, "dir_path");
    if (directory !== undefined && (typeof directory !== "string" || directory.length > 4096 || /\p{Cc}/u.test(directory))) {
      return undefined;
    }
    const wrapped = resultText(field(result, "llmContent"));
    const output = wrapped?.replace(/^<untrusted_context>\r?\n([\s\S]*?)\r?\n<\/untrusted_context>$/u, "$1");
    const footer = output?.startsWith("Output: ")
      ? /\r?\nExit Code: (-?\d+)(?:\r?\n(?:Signal|Background PIDs|Process Group PGID): [^\r\n]*)*\r?\n?$/u.exec(output)
      : null;
    const code = footer ? exitCodeField({ exitCode: Number(footer[1]) }) : undefined;
    const header = code === undefined || code === 0 || !footer || output === undefined ? undefined
      : { exitCode: code, body: output.slice("Output: ".length, footer.index) };

    return withShellSkip(withExitEvidence({
      command,
      cwd: directory === undefined ? cwd : resolve(cwd, directory),
      exitCodeSource: "unknown",
      output: resultText(field(result, "stderr")) ?? output,
      isError: failed,
      background: field(input, "is_background") === true || output?.startsWith("Command moved to background"),
      interrupted: output?.startsWith("Command cancelled") || /\r?\nSignal: \S+/u.test(footer?.[0] ?? ""),
      edits: [],
    }, exitCodeField(result) ?? exitCodeField(record), header));
  },
  renderSyncResponse(noteText) {
    return JSON.stringify({ hookSpecificOutput: { hookEventName: "AfterTool", additionalContext: noteText } });
  },
});
