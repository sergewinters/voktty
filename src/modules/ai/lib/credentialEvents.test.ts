import { expect, it, vi } from "vitest";
import { emit } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { clearCustomEndpointKey, clearKey, setCustomEndpointKey, setKey } from "@/modules/ai/lib/keyring";

vi.mock("@tauri-apps/api/event", () => ({ emit: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

it("announces only credential identifiers across windows after writes and clears", async () => {
  await setKey("openai", "fixture");
  await setCustomEndpointKey("openai", "fixture");
  await clearKey("openai");
  await clearCustomEndpointKey("openai");
  expect(vi.mocked(emit).mock.calls).toEqual(
    ["provider:openai", "endpoint:openai", "provider:openai", "endpoint:openai"]
      .map((id) => ["voktty://ai-credential-changed", id]),
  );
  vi.mocked(invoke).mockRejectedValueOnce(new Error("write failed"));
  await expect(setKey("openai", "fixture")).rejects.toThrow("write failed");
  expect(emit).toHaveBeenCalledTimes(4);
});
