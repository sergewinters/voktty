import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { connectWithSessionPicker } from "@/modules/ssh/managedConnection";
import {
  closeRemoteSessionById,
  openHeldRemoteSession,
  remoteSessions,
} from "@/modules/remote/sessionManager";

const mocks = vi.hoisted(() => ({ open: vi.fn(), close: vi.fn(), invoke: vi.fn() }));
vi.mock("@/modules/remote/client", () => ({
  openRemoteWorkspace: mocks.open,
  closeRemoteWorkspace: mocks.close,
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke: mocks.invoke }));

const profile = { id: "p", name: "dev", host: "dev.invalid", initialDirectory: "/srv" };
const info = {
  session_id: 17, architecture: "x86_64", workspace_root: "/srv",
  helper_version: "1", capabilities: ["exec.run"],
};
const probe = { supported: true, multiplexer: "tmux", sessions: [] };

beforeEach(() => {
  mocks.open.mockReset().mockResolvedValue(info);
  mocks.invoke.mockReset().mockResolvedValue(probe);
  mocks.close.mockReset().mockResolvedValue(undefined);
});
afterEach(async () => {
  await remoteSessions.closeAll();
});

it("shares one authenticated connection across listing, refresh and workspace activation", async () => {
  const start = vi.fn(async (selected) => {
    expect(selected).toMatchObject({ activeMultiplexerSession: "dev", multiplexerAction: "attach" });
    const held = await openHeldRemoteSession("workspace", selected.id, selected, "/srv");
    expect(held.session_id).toBe(17);
  });
  await connectWithSessionPicker(profile, true, () => true, async (_, refresh) => {
    expect(await refresh()).toEqual(probe);
    return { action: "attach", sessionName: "dev" };
  }, start);
  expect(start).toHaveBeenCalledOnce();
  expect(mocks.open).toHaveBeenCalledOnce();
  expect(mocks.invoke.mock.calls).toEqual([
    ["ssh_list_multiplexer_sessions", { sessionId: 17 }],
    ["ssh_list_multiplexer_sessions", { sessionId: 17 }],
  ]);
  await closeRemoteSessionById("workspace", 17);
  expect(mocks.close).toHaveBeenCalledWith(17);
});

it("releases the provisional lease when the picker is cancelled", async () => {
  const start = vi.fn();
  await connectWithSessionPicker(profile, true, () => true, async () => null, start);
  expect(start).not.toHaveBeenCalled();
  expect(remoteSessions.snapshot()[0]?.leases).toBe(0);
});

it("never redials on a failed authenticated probe", async () => {
  mocks.invoke.mockRejectedValueOnce(new Error("timeout"));
  const start = vi.fn();
  await expect(connectWithSessionPicker(profile, false, () => true, vi.fn(), start))
    .rejects.toThrow("timeout");
  expect(mocks.invoke).toHaveBeenCalledOnce();
  expect(start).not.toHaveBeenCalled();
  expect(remoteSessions.snapshot()[0]?.leases).toBe(0);
});

it("keeps the original probe for a helper without exec.run", async () => {
  mocks.open.mockResolvedValueOnce({ ...info, capabilities: [] });
  const start = vi.fn();
  await connectWithSessionPicker(profile, false, () => true, vi.fn(), start);
  expect(mocks.invoke).toHaveBeenCalledWith("ssh_list_multiplexer_sessions", { connection: profile });
  expect(start).toHaveBeenCalledOnce();
});

it("drops a selection superseded while the picker was open", async () => {
  let current = true;
  const start = vi.fn();
  await connectWithSessionPicker(profile, true, () => current, async () => {
    current = false;
    return { action: "new" };
  }, start);
  expect(start).not.toHaveBeenCalled();
  expect(remoteSessions.snapshot()[0]?.leases).toBe(0);
});
