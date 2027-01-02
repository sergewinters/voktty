// @vitest-environment happy-dom
import { invoke } from "@tauri-apps/api/core";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import type { Session } from "@/modules/harness/lib/session";
import {
  clearLiveAgentRegistry,
  registerLiveAgent,
} from "@/modules/teams/lib/agentRegistry";
import {
  parseReview,
  reviewAssessment,
  reviewSource,
} from "../model/delegationReview";
import DelegationReview from "./DelegationReview";

vi.mock("@/modules/i18n", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock("@/modules/teams/lib/agentLauncher", () => ({ MAX_TEAM_AGENTS: 6 }));
vi.mock("@/lib/platform", () => ({ IS_LINUX: true, IS_MAC: false }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

const assignment = {
  id: "ui",
  owner: "alice",
  model: null,
  goal: "Navigation",
  reads: [],
  files: ["src/ui"],
  dependsOn: [],
  output: "Menu",
  check: "Keyboard test",
  done: "Focus returns",
};
const draft = {
  task: "release",
  revision: "r1",
  integrate: "Lead",
  retain: "Review",
  solo: "Sequence",
  work: "clear" as const,
  tasks: [
    assignment,
    { ...assignment, id: "docs", goal: "Guide", owner: null, files: ["docs"] },
  ],
};
function session(cwd: string): Session {
  return {
    id: "chat",
    title: "",
    model: "test",
    harness: "codex",
    runtimeMode: "supervised",
    modelSettings: {},
    cwd,
    blocks: [
      {
        id: "1",
        role: "assistant",
        text: ["```voktty-proposal", JSON.stringify(draft), "```"].join("\n"),
      },
    ],
  };
}

it("only reviews a single completed assistant offer in the latest turn", () => {
  const s = session("/project");
  expect(reviewSource({ ...s, busy: true })).toBeNull();
  const block = s.blocks[0];
  expect(
    reviewSource({ ...s, blocks: [{ ...block, streaming: true }] }),
  ).toBeNull();
  expect(
    reviewSource({ ...s, blocks: [{ ...block, text: block.text.repeat(2) }] }),
  ).toBeNull();
  s.blocks.push({ ...block, role: "user" });
  expect(reviewSource(s)).toBeNull();
});

it("checks a local reservation only on request and ignores a replaced worker's reply", async () => {
  const project = "/existing";
  const lead = {
    sessionId: "chat",
    agentName: "lead",
    isOrchestrator: true,
    projectPath: project,
    agentToken: "a".repeat(32),
    launchedAt: "now",
    permissions: { canManageAgents: true },
    role: "lead",
  };
  const worker = {
    ...lead,
    sessionId: "worker",
    agentName: "alice",
    agentToken: "b".repeat(32),
    isOrchestrator: false,
  };
  const node = document.createElement("div");
  const root = createRoot(node);
  try {
    registerLiveAgent(lead);
    registerLiveAgent(worker);
    act(() =>
      root.render(
        <DelegationReview session={session(project)} checkout={project} />,
      ),
    );
    expect(node.textContent).toContain("reviewSplit.recover");
    expect(node.textContent).not.toContain("reviewSplit.accept");
    expect(invoke).not.toHaveBeenCalled();
    const click = async () => {
      await act(async () => {
        node.querySelector<HTMLButtonElement>("details button")?.click();
      });
    };
    vi.mocked(invoke).mockResolvedValueOnce(true);
    await click();
    expect(invoke).toHaveBeenCalledWith("control_check_reservation", {
      input: {
        project,
        sessionId: "chat",
        agentToken: lead.agentToken,
        workerSessionId: "worker",
        agent: "alice",
        taskId: "ui",
      },
    });
    expect(node.textContent).toContain("reviewSplit.reservationMatched");
    vi.mocked(invoke).mockRejectedValueOnce(new Error("private diagnostic"));
    await click();
    expect(node.textContent).toContain("reviewSplit.reservationUnknown");
    expect(node.textContent).not.toContain("private diagnostic");
    let resolve!: (value: boolean) => void;
    vi.mocked(invoke).mockReturnValueOnce(
      new Promise<boolean>((done) => {
        resolve = done;
      }),
    );
    await click();
    expect(node.textContent).toContain("reviewSplit.checkingReservation");
    act(() => registerLiveAgent({ ...worker }));
    await act(async () => resolve(true));
    expect(node.textContent).not.toContain("reviewSplit.reservationMatched");
    act(() =>
      registerLiveAgent({
        ...worker,
        agentToken: "c".repeat(32),
        isRemote: true,
      }),
    );
    expect(node.querySelector("details button")).toBeNull();
    expect(invoke).toHaveBeenCalledTimes(3);
  } finally {
    act(() => root.unmount());
    clearLiveAgentRegistry();
    vi.resetAllMocks();
  }
});

it("rejects extra authority, missing evidence and unsafe paths", () => {
  for (const extra of [
    { launch: true },
    { task: "" },
    { tasks: [assignment, { ...assignment, files: ["../private"] }] },
  ])
    expect(parseReview(JSON.stringify({ ...draft, ...extra }))).toBeNull();
  expect(parseReview(" ".repeat(16384) + JSON.stringify(draft))).toBeNull();
  expect(reviewAssessment(draft, 1, ["alice"]).action).toBe("recover");
  expect(reviewAssessment({ ...draft, work: null }, 1, []).action).toBe(
    "recover",
  );
  expect(reviewAssessment(draft, 0, [])).toMatchObject({
    limits: ["launch-unavailable", "no-slots", "unknown-cost"],
  });
});

it("keeps local edits on resume, invalidates a provider change and suppresses rejected scope", () => {
  const container = document.createElement("div");
  const root = createRoot(container);
  const show = (s: Session) =>
    act(() => root.render(<DelegationReview session={s} checkout={s.cwd} />));
  const click = (key: string) =>
    act(() => {
      const button = Array.from(container.querySelectorAll("button")).find(
        (b) => b.textContent === key,
      );
      if (!button) throw new Error(key);
      button.click();
    });
  const s = session("/one");
  show(s);
  expect(container.querySelectorAll("details")).toHaveLength(2);
  click("common.edit");
  const field = container.querySelector("textarea");
  if (!field) throw new Error("Missing editor");
  act(() => {
    Object.getOwnPropertyDescriptor(
      HTMLTextAreaElement.prototype,
      "value",
    )?.set?.call(field, JSON.stringify({ ...draft, integrate: "Reviewer" }));
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
  click("common.save");
  act(() => root.render(null));
  show(s);
  expect(container.textContent).toContain("Reviewer");
  show({ ...s, providerAccountId: "other" });
  expect(container.textContent).toContain("teams.reviewSplit.stale");
  show(s);
  expect(container.textContent).toContain("teams.reviewSplit.stale");
  show(session("/two"));
  click("common.reject");
  act(() => root.render(null));
  show(session("/two"));
  expect(container.textContent).toBe("");
  show(session("/three"));
  expect(container.querySelectorAll("details")).toHaveLength(2);
  act(() => root.unmount());
});
