import { asFields, field, textField } from "../shared/field-extract.js";
import { createGeminiJsonDecoder } from "../shared/gemini-json-decoder.js";

const decoder = createGeminiJsonDecoder({
  id: "antigravity",
  fields: { session: ["conversationId", "session_id", "sessionId"] },
  shellTools: ["run_command", "run_shell_command"],
});

export const antigravityDecoder: typeof decoder = {
  ...decoder,
  decodeHook(payload) {
    const record = asFields(payload);
    if (record === undefined) return undefined;
    const workspaces = field(record, "workspacePaths");
    const tool = asFields(field(record, "toolCall"));
    return decoder.decodeHook({
      ...record,
      toolName: textField(tool, 256, "name") ?? textField(record, 256, "toolName", "tool_name"),
      repoRoot: Array.isArray(workspaces) && workspaces.length === 1 && typeof workspaces[0] === "string"
        ? workspaces[0] : field(record, "repoRoot"),
    });
  },
};
