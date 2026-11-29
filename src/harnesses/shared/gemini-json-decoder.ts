import { createJsonHookDecoder, type JsonHookDecoderOptions } from "./json-hook-decoder.js";

export function createGeminiJsonDecoder(options: JsonHookDecoderOptions) {
  return createJsonHookDecoder({
    session: ["session_id", "sessionId"],
    event: ["hook_event_name", "hookEventName"],
    tool: ["tool_name", "toolName"],
  }, {
    shellTools: ["run_shell_command"],
    ...options,
    eventNames: {
      BeforeTool: "PreToolUse",
      AfterTool: "PostToolUse",
      BeforeAgent: "UserPromptSubmit",
      AfterAgent: "Stop",
      ...options.eventNames,
    },
  });
}
