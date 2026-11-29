import { parseClaudeHookPayload } from "../../agent/adapters/claude-code.js";
import { isSafeSessionId } from "../../core/agent-session.js";
import { createClaudeJsonDecoder } from "../shared/claude-json-decoder.js";
import { readClaudeShellOutcome } from "../shared/claude-hook-outcome.js";
import { createClaudeTranscriptReducer } from "../shared/claude-transcript.js";
import { field } from "../shared/field-extract.js";
import { editOutcome } from "../shared/tool-outcome.js";

export { createClaudeTranscriptReducer };

export const claudeCodeDecoder = createClaudeJsonDecoder({
  id: "claude-code",
  readAgent: parseClaudeHookPayload,
  readOutcome(record, eventName, shellTool, readAgent) {
    if (shellTool) {
      // The installed Claude shell hook uses the native event, tool, and session fields.
      const event = field(record, "hook_event_name");
      const tool = field(record, "tool_name");
      if ((event !== "PostToolUse" && event !== "PostToolUseFailure")
        || (tool !== "Bash" && tool !== "PowerShell")
        || !isSafeSessionId(field(record, "session_id"))) return undefined;
      return readClaudeShellOutcome(record, event);
    }
    return eventName === "PostToolUse" ? editOutcome(readAgent()) : undefined;
  },
  createTranscriptReducer: createClaudeTranscriptReducer,
  renderSyncResponse(noteText) {
    return JSON.stringify({
      hookSpecificOutput: { hookEventName: "PostToolUseFailure", additionalContext: noteText },
    });
  },
});
