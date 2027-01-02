import type { SshConnection } from "@/modules/ssh/types";
import type { PtySession } from "@/modules/terminal/lib/pty-bridge";

type Terminal = Pick<PtySession, "inspectActivity">;
const guards = new WeakMap<Terminal, {
  blocked: boolean;
  checking: boolean;
  pendingPrompt: boolean;
}>();

export function suspendManualSshAttachments(pty: Terminal) {
  guards.set(pty, { blocked: true, checking: false, pendingPrompt: false });
}

export function captureAttachmentPermission(pty: Terminal) {
  const guard = guards.get(pty);
  if (guard?.blocked) return null;
  return () => guards.get(pty) === guard;
}

// Remote output can emit prompt markers while ssh still owns the terminal.
export async function checkManualSshReturn(pty: Terminal) {
  const guard = guards.get(pty);
  if (!guard?.blocked || !pty.inspectActivity) return;
  if (guard.checking) {
    guard.pendingPrompt = true;
    return;
  }
  guard.checking = true;
  try {
    do {
      guard.pendingPrompt = false;
      try {
        if ((await pty.inspectActivity("job")) === false) guard.blocked = false;
      } catch {
        // Keep paths blocked until a prompt can confirm the shell is idle.
      }
    } while (guard.blocked && guard.pendingPrompt && guards.get(pty) === guard);
  } finally {
    guard.checking = false;
  }
}

// Terminal text is a hint for an explicit action, never a connection grant.
export function manualSshTarget(input: string) {
  if (input.length > 96) return null;
  const match = /^ssh(?:\.exe)?[ \t]+([a-zA-Z_][\w.-]{0,31})@((?:\d{1,3}\.){3}\d{1,3})$/.exec(input);
  if (!match) return null;
  const [, user, host] = match;
  if (host.split(".").some((part) => Number(part) > 255 || String(Number(part)) !== part)) {
    return null;
  }
  return { user, host, name: `${user}@${host}` };
}

export function manualSshOffer(input: string, current: () => boolean) {
  const target = manualSshTarget(input);
  if (!target) return null;
  let used = false;
  return {
    name: target.name,
    open() {
      if (used || !current()) return;
      used = true;
      const connection: SshConnection = {
        ...target,
        id: crypto.randomUUID(),
        multiplexerMode: "none",
      };
      window.dispatchEvent(new CustomEvent("voktty:connect-ssh", {
        detail: { connection, openTab: true },
      }));
    },
  };
}
