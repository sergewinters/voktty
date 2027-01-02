// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { createTabIdentity } from "@/modules/tabs/lib/tabIdentity";
import type { TerminalTab } from "@/modules/tabs/lib/useTabs";
import { useWindowTitle } from "@/modules/tabs/lib/useWindowTitle";

const setTitle = vi.hoisted(() => vi.fn(async (_title: string) => {}));
vi.mock("@tauri-apps/api/window", () => ({ getCurrentWindow: () => ({ setTitle }) }));

function View({ tab }: { tab: TerminalTab }) {
  useWindowTitle(tab, "C:\\work\\local");
  return null;
}

it("shows the managed host and active pane, then restores the local project", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const root = createRoot(document.createElement("div"));
  const previous = document.title;
  const tab: TerminalTab = {
    ...createTabIdentity("default", () => "title-test"),
    id: 1,
    spaceId: "default",
    kind: "terminal",
    title: "shell",
    activeLeafId: 2,
    paneTree: { kind: "leaf", id: 2, cwd: "/srv/project" },
    workspaceEnv: {
      kind: "ssh",
      connection: { id: "fixture", host: "192.0.2.1", name: "root@192.0.2.1" },
      root: "/srv",
      sessionId: 71,
    },
  };
  try {
    await act(async () => root.render(<View tab={tab} />));
    expect(document.title).toContain("root@192.0.2.1");
    expect(document.title).toContain("project");
    expect(document.title).not.toContain("local");
    expect(setTitle).toHaveBeenLastCalledWith(document.title);
    const local: TerminalTab = {
      ...tab,
      workspaceEnv: { kind: "local" },
      paneTree: { kind: "leaf", id: 2, cwd: "C:\\work\\local" },
    };
    await act(async () => root.render(<View tab={local} />));
    expect(document.title).toBe("local");
    expect(setTitle).toHaveBeenLastCalledWith("local");
  } finally {
    await act(async () => root.unmount());
    document.title = previous;
    vi.unstubAllGlobals();
  }
});
