// The native payload has no event discriminator, so the installed command passes it in argv.
export const ANTIGRAVITY_RESPONSES = {
  PreToolUse: "",
  PostToolUse: "{}",
  Stop: '{"decision":""}',
} as const;

export type AntigravityHookEvent = keyof typeof ANTIGRAVITY_RESPONSES;

export function isAntigravityHookEvent(value: string | undefined): value is AntigravityHookEvent {
  return value !== undefined && Object.hasOwn(ANTIGRAVITY_RESPONSES, value);
}
