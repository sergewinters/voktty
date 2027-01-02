import { afterEach, expect, it, vi } from "vitest";
import {
  captureAttachmentPermission,
  checkManualSshReturn,
  manualSshOffer,
  manualSshTarget,
  suspendManualSshAttachments,
} from "@/modules/terminal/lib/manualSsh";
import { extractCurrentPromptInput } from "@/modules/terminal/lib/terminalSuggestStore";

afterEach(() => vi.unstubAllGlobals());

it("blocks local paths across remote prompts and invalidates outstanding pastes", async () => {
  const inspectActivity = vi.fn().mockRejectedValueOnce(new Error()).mockResolvedValueOnce(true)
    .mockResolvedValueOnce(false);
  const pty = { inspectActivity };
  const before = captureAttachmentPermission(pty);
  suspendManualSshAttachments(pty);
  expect(before?.()).toBe(false);
  expect(captureAttachmentPermission({})?.()).toBe(true);
  for (let i = 0; i < 2; i++) {
    await checkManualSshReturn(pty);
    expect(captureAttachmentPermission(pty)).toBeNull();
  }
  await checkManualSshReturn(pty);
  expect(inspectActivity).toHaveBeenCalledWith("job");
  expect(captureAttachmentPermission(pty)?.()).toBe(true);
  expect(before?.()).toBe(false);
});

it("rechecks once when the local prompt arrives during a busy probe", async () => {
  const inspectActivity = vi.fn().mockResolvedValueOnce(true).mockResolvedValueOnce(false);
  const pty = { inspectActivity };
  suspendManualSshAttachments(pty);
  const first = checkManualSshReturn(pty);
  for (let i = 0; i < 10; i++) void checkManualSshReturn(pty);
  expect(inspectActivity).toHaveBeenCalledTimes(1);
  expect(captureAttachmentPermission(pty)).toBeNull();
  await first;
  expect(inspectActivity).toHaveBeenCalledTimes(2);
  expect(captureAttachmentPermission(pty)?.()).toBe(true);
});

it("ignores stale activity results and coalesces simultaneous prompt markers", async () => {
  const pty = { inspectActivity: vi.fn().mockResolvedValue(false) };
  suspendManualSshAttachments(pty);
  const first = checkManualSshReturn(pty);
  void checkManualSshReturn(pty);
  suspendManualSshAttachments(pty);
  await first;
  expect(pty.inspectActivity).toHaveBeenCalledTimes(1);
  expect(captureAttachmentPermission(pty)).toBeNull();
});

it("offers an independent managed terminal only on explicit selection", () => {
  const dispatchEvent = vi.fn();
  vi.stubGlobal("window", { dispatchEvent });
  const input = extractCurrentPromptInput("PS C:\\Users\\Test> ssh root@192.0.2.1");
  const offer = manualSshOffer(input, () => true);
  expect(offer?.name).toBe("root@192.0.2.1");
  expect(dispatchEvent).not.toHaveBeenCalled();
  offer?.open();
  offer?.open();
  expect(dispatchEvent).toHaveBeenCalledTimes(1);
  const [event] = dispatchEvent.mock.calls[0];
  expect(event.type).toBe("voktty:connect-ssh");
  expect(event.detail).toEqual({
    connection: {
      id: expect.any(String),
      name: "root@192.0.2.1",
      host: "192.0.2.1",
      user: "root",
      multiplexerMode: "none",
    },
    openTab: true,
  });
});

it("ignores an offer from a replaced terminal", () => {
  const dispatchEvent = vi.fn();
  vi.stubGlobal("window", { dispatchEvent });
  const offer = manualSshOffer("ssh.exe alice@192.0.2.1", () => false);
  expect(offer).not.toBeNull();
  offer?.open();
  expect(dispatchEvent).not.toHaveBeenCalled();
});

it.each([
  "ssh root@192.0.2.1 uptime",
  "ssh -J relay root@192.0.2.1",
  "ssh -p 2222 root@192.0.2.1",
  "ssh root@192.0.2.1;exit",
  "ssh root@192.0.2.1\nexit",
  "ssh root@192.0.2.999",
  "ssh root@192.00.2.1",
  "ssh -oProxyCommand@192.0.2.1",
  "ssh user:password@192.0.2.1",
  "ssh alias",
])("leaves unsupported commands alone (%s)", (input) => {
  expect(manualSshTarget(input)).toBeNull();
});
