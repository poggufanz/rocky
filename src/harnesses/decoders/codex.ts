import { parseCodexHookPayload } from "../../agent/adapters/codex.js";
import { createClaudeJsonDecoder } from "../shared/claude-json-decoder.js";
import { CODEX_SHELL_TOOLS, createCodexTranscriptReducer, readCodexShellOutcome } from "../shared/codex-rollout.js";
import { editOutcome } from "../shared/tool-outcome.js";

export const codexDecoder = createClaudeJsonDecoder({
  id: "codex",
  fields: {
    session: ["session_id", "sessionId", "session-id", "thread_id", "threadId", "thread-id",
      "conversation_id", "conversationId", "conversation-id"],
    event: ["hook_event_name", "hookEventName", "hook-event-name", "event_name", "eventName", "event", "type"],
    tool: ["tool_name", "toolName", "tool"],
  },
  shellTools: CODEX_SHELL_TOOLS,
  readAgent: parseCodexHookPayload,
  readOutcome(record, _eventName, shellTool, readAgent) {
    return shellTool ? readCodexShellOutcome(record) : editOutcome(readAgent());
  },
  createTranscriptReducer: createCodexTranscriptReducer,
});
