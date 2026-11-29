import { capSyncResponse } from "../projections/to-tool-result.js";
import type { DecodedHookInput, HarnessDecoder, NormalizedToolOutcome } from "../types.js";
import { asFields, readListeningFields, textField, type Fields } from "./field-extract.js";

export interface JsonHookFields {
  session: readonly string[];
  event: readonly string[];
  tool: readonly string[];
}

type ReadAgent = () => DecodedHookInput["agent"];

export interface JsonHookDecoderOptions {
  id: HarnessDecoder["id"];
  fields?: Partial<JsonHookFields>;
  eventNames?: Readonly<Record<string, string>>;
  shellTools?: Iterable<string>;
  shellEvents?: readonly string[];
  readAgent?: (record: Fields, now: number) => ReturnType<ReadAgent>;
  readOutcome?: (
    record: Fields, eventName: "PostToolUse" | "PostToolUseFailure", shellTool: boolean, readAgent: ReadAgent,
  ) => NormalizedToolOutcome | undefined;
  createTranscriptReducer?: HarnessDecoder["createTranscriptReducer"];
  renderSyncResponse?: HarnessDecoder["renderSyncResponse"];
}

export function createJsonHookDecoder(defaults: JsonHookFields, options: JsonHookDecoderOptions): HarnessDecoder {
  const fields = { ...defaults, ...options.fields };
  const shellTools = new Set(options.shellTools);
  const { id, eventNames, renderSyncResponse, readAgent, readOutcome } = options;
  return {
    id,
    decodeHook(raw, now = Date.now()) {
      const record = asFields(raw);
      if (record === undefined) return undefined;
      const sessionId = textField(record, 256, ...fields.session);
      const nativeEvent = textField(record, 256, ...fields.event);
      const eventName = nativeEvent !== undefined && eventNames !== undefined && Object.hasOwn(eventNames, nativeEvent)
        ? eventNames[nativeEvent] : nativeEvent;
      const listening = readListeningFields(record, sessionId);
      const toolName = textField(record, 256, ...fields.tool);
      const shellTool = (toolName !== undefined && shellTools.has(toolName))
        || (nativeEvent !== undefined && options.shellEvents?.includes(nativeEvent) === true);
      const agent = () => readAgent?.(record, now);
      return {
        harnessId: id, eventName, sessionId, shellTool, listening,
        get agent() { return agent(); },
        get outcome() {
          if (eventName !== "PostToolUse" && eventName !== "PostToolUseFailure") return undefined;
          return readOutcome?.(record, eventName, shellTool, agent);
        },
      };
    },
    createTranscriptReducer: options.createTranscriptReducer ?? (() => ({ consume: () => [], finish: () => [] })),
    ...(renderSyncResponse === undefined ? {} : {
      renderSyncResponse: (noteText: string) => capSyncResponse(renderSyncResponse(noteText)),
    }),
  };
}
