import { emit, listen } from "@tauri-apps/api/event";

const eventName = "voktty://ai-credential-changed";

export function notifyCredentialChanged(id: `provider:${string}` | `endpoint:${string}`) {
  return emit(eventName, id);
}

export function onCredentialChanged(handle: (id: string) => void) {
  return listen<string>(eventName, ({ payload }) => handle(payload));
}
