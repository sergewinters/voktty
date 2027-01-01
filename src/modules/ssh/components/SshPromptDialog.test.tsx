// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { currentSshPrompts, requestSshPrompt } from "../promptQueue";
import { SshPromptDialog } from "./SshPromptDialog";

const mocks = vi.hoisted(() => ({ listen: vi.fn(), invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: mocks.listen }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: mocks.invoke }));
vi.mock("@/modules/i18n", () => ({ t: (key: string) => key, useTranslation: () => ({ t: (key: string) => key }) }));

it("keeps typed text with its original request and expires queued OpenSSH prompts", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.useFakeTimers();
  mocks.listen.mockResolvedValue(vi.fn());
  const root = createRoot(document.createElement("div"));
  const field = () => document.querySelector<HTMLInputElement>('input[type="password"]');
  try {
    await act(async () => root.render(<SshPromptDialog />));
    let result: Promise<string | null> | undefined;
    await act(async () => { result = requestSshPrompt("SFTP", false); });
    const first = currentSshPrompts()[0];
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(field(), "typed");
      field()?.dispatchEvent(new Event("input", { bubbles: true }));
      mocks.listen.mock.calls[0][1]({ payload: { id: "remote", message: "OpenSSH", confirm: false } });
    });
    expect(field()?.value).toBe("typed");
    expect(document.body.textContent).toContain("SFTP");
    await act(async () => { document.querySelector<HTMLButtonElement>('button[type="submit"]')?.click(); });
    expect(await result).toBe("typed");
    expect(field()?.value).toBe("");
    first.respond(null);
    expect(currentSshPrompts()[0].message).toBe("OpenSSH");
    await act(async () => {
      mocks.listen.mock.calls[0][1]({ payload: { id: "another", message: "Other", confirm: false } });
      mocks.listen.mock.calls[1][1]({ payload: "another" });
    });
    expect(currentSshPrompts()).toHaveLength(1);
    expect(mocks.invoke).not.toHaveBeenCalled();
    await act(async () => { await vi.advanceTimersByTimeAsync(120_000); });
    expect(mocks.invoke).toHaveBeenCalledExactlyOnceWith("remote_ssh_prompt_answer", { id: "remote", answer: null });
    expect(currentSshPrompts()).toHaveLength(0);
  } finally {
    await act(async () => root.unmount());
    for (const prompt of currentSshPrompts()) prompt.respond(null);
    vi.useRealTimers();
    vi.unstubAllGlobals();
  }
});
