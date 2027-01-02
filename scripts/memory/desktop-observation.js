import { createElement, useLayoutEffect, useRef } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ThemeProvider } from "@/modules/theme";
import { useTerminalSession, disposeSession } from "@/modules/terminal/lib/useTerminalSession";
import { useTerminalFileDrop } from "@/modules/terminal/lib/useTerminalFileDrop";
import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import { useControlBridge } from "@/modules/control/useControlBridge";
import {
  captureTeamHistoryReader,
  generateAgentToken,
  registerLiveAgentWithControl,
} from "@/modules/teams/lib/agentRegistry";
import { beginTeamCompaction } from "@/modules/teams/lib/runtimeObservation";
import { createNativeMemoryPresentation } from "@/modules/workspace-kit/lib/nativeMemory";
import { TeamMemoryHistory } from "@/modules/workspace-kit/components/MemoryHistory";
import { createRemoteMemoryTransport } from "@/modules/workspace-kit/lib/remoteMemoryTransport";
import { closeRemoteSessionById, openHeldRemoteSession, remoteSessions } from "@/modules/remote/sessionManager";
import { connectWithSessionPicker } from "@/modules/ssh/managedConnection";
import { SshPromptDialog } from "@/modules/ssh/components/SshPromptDialog";
import { SshSessionPickerModal } from "@/modules/ssh/components/SshSessionPickerModal";
import { ProjectMemoryButton } from "@/modules/workspace-kit/components/ProjectMemoryButton";
import { t } from "@/modules/i18n";
import { remotePath } from "@/modules/connections/model/remoteProjects";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { openPty } from "@/modules/terminal/lib/pty-bridge";
import { clipboardAttachment, uploadAttachments } from "@/modules/terminal/lib/terminalAttachments";

async function waitForPanel(step, find, timeout = 9000) {
  stage = step;
  const deadline = performance.now() + timeout;
  while (performance.now() < deadline) {
    const result = find();
    if (result) return result;
    await new Promise((resolve) => setTimeout(resolve, 75));
  }
  throw new Error("Missing panel state");
}

async function checkHandoff(panel) {
  stage = "handoff";
  const evidence = await (await fetch("/evidence")).json();
  const input = () => panel.querySelector("input[type=search]");
  const search = (task) => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(
      input(), task,
    );
    flushSync(() => input().dispatchEvent(new Event("input", { bubbles: true })));
  };
  function choose(candidate) {
    search(candidate.task);
    if (panel.querySelector('pre, fieldset button[aria-pressed="true"]'))
      throw new Error("Automatically selected an incomplete handoff");
    const option = [...panel.querySelectorAll("fieldset button")].find(
      (button) => button.textContent === candidate.path,
    );
    flushSync(() => option.click());
    if (panel.querySelector("pre")?.textContent !== candidate.text)
      throw new Error("Manual selection lost the observed document");
  }
  stage = "truncated";
  choose(evidence.cut);
  async function refreshCatalog(mode) {
    stage = mode;
    const response = await fetch("/" + mode, { method: "POST" });
    if (!response.ok) throw new Error("Cannot change temporary catalog");
    const previous = input();
    const refresh = [...panel.querySelectorAll("button")].find(
      (button) => button.textContent === t("common.refresh"),
    );
    refresh.click();
    await waitForPanel(mode, () => !previous.isConnected && input());
    if (panel.textContent.includes(t("projectMemory.incomplete")) !== (mode === "partial"))
      throw new Error("Incorrect snapshot coverage");
  }
  await refreshCatalog("partial");
  try {
    choose({ task: evidence.task, path: evidence.path, text: evidence.published });
  } finally {
    await refreshCatalog("restore");
  }
  stage = "tie";
  search(evidence.tiedTask);
  if (panel.querySelector('pre, fieldset button[aria-pressed="true"]'))
    throw new Error("Automatically selected a tied handoff");
  const choices = [...panel.querySelectorAll("button")].filter(
    (button) => !button.closest("fieldset") && button.textContent.endsWith(".md"),
  );
  if (choices.length !== evidence.choices.length)
    throw new Error("Unexpected handoff candidates");
  for (const { path, state } of evidence.choices) {
    const choice = choices.find((button) => button.textContent === path.split("/").pop());
    flushSync(() => choice.click());
    if (panel.querySelector('fieldset button[aria-pressed="true"]')?.textContent !== path ||
        !panel.querySelector("pre")?.textContent.includes("- state: " + state))
      throw new Error("Wrong handoff selected");
  }
  stage = "handoff";
  search(evidence.task);
  const selected = panel.querySelector('fieldset button[aria-pressed="true"]');
  const summary = [...panel.querySelectorAll("details")].find(
    (item) => item.querySelector("summary")?.textContent ===
      "Handoff v1 · " + evidence.task + " · " + evidence.milestone,
  );
  const fields = summary?.querySelector("p")?.textContent.split("\n");
  if (selected?.textContent !== evidence.path ||
      !evidence.fields.every((field) => fields?.includes(field)))
    throw new Error("Handoff differs from CLI brief");
  stage = "reference";
  const link = summary.querySelector("button");
  if (link?.textContent !== evidence.reference) throw new Error("Wrong reference");
  link.click();
  await waitForPanel("reference", () =>
    !input().value &&
    panel.querySelector('fieldset button[aria-pressed="true"]')?.textContent === evidence.reference &&
    panel.querySelector("pre")?.textContent === evidence.text,
  );
}

async function checkMemoryPanel(target, snapshot, afterRead) {
  const host = document.body.appendChild(document.createElement("div"));
  const view = createRoot(host);
  const dialog = () => document.querySelector('[role="dialog"]');
  const render = (target) =>
    flushSync(() => view.render(createElement(ProjectMemoryButton, { target })));
  try {
    stage = "trigger";
    render(target);
    host.querySelector("button").click();
    const browse = await waitForPanel("browse", () =>
      [...(dialog()?.querySelectorAll("button") ?? [])].find(
        (button) => !button.disabled && button.textContent === t("common.browse"),
      ),
    );
    if (dialog().querySelector("dd")?.textContent !== target.path)
      throw new Error("Wrong memory directory");
    browse.click();
    const panel = await waitForPanel("catalog", () =>
      dialog()?.querySelector("fieldset button") && dialog(),
    );
    await checkHandoff(panel);
    if (snapshot && (
      !panel.textContent.includes(t("projectMemory.history.localOnly")) ||
      panel.textContent.includes(t("projectMemory.recordHandoff"))
    )) throw new Error("Incorrect SSH actions");
    const documents = snapshot?.files.filter(
      (file) => file.fact.kind === "file" && file.fact.text,
    ) ?? [];
    if (snapshot && documents.length < 2) throw new Error("Incomplete fixture");
    for (const file of documents.slice(0, 2)) {
      stage = "document";
      const option = [...panel.querySelectorAll("fieldset button")].find(
        (button) => button.textContent === file.path,
      );
      option.click();
      await waitForPanel("content", () =>
        option.getAttribute("aria-pressed") === "true" &&
        panel.querySelector("pre")?.textContent === file.fact.text,
      );
    }
    await afterRead?.(panel);
    render(null);
    await waitForPanel("withdraw", () => !dialog() && !panel.isConnected);
  } finally {
    view.unmount();
    host.remove();
  }
}

async function checkReadFault(panel, target) {
  stage = "fault";
  const session = () => remoteSessions.snapshot().find(
    (entry) => entry.key.profileId === target.environment.connection.id,
  );
  const id = session().sessionId;
  const expected = panel.querySelector("pre").textContent;
  let lost = false;
  const stop = await listen("voktty:ssh-channel-lost", ({ payload }) => {
    if (payload !== id) return;
    lost = true;
    remoteSessions.channelLost(payload);
  });
  const refresh = () => [...panel.querySelectorAll("button")].find(
    (button) => button.textContent === t("common.refresh"),
  ).click();
  try {
    const mode = await (await fetch("/fault", { method: "POST" })).text();
    if (mode !== "delay" && mode !== "drop") throw new Error("Missing fault");
    const started = performance.now();
    refresh();
    if (mode === "delay") {
      await waitForPanel("pending", () => panel.querySelector('[aria-busy="true"]'));
      await waitForPanel("timeout", () =>
        panel.querySelector("[role=alert] code")?.textContent === "timeout",
        68000,
      );
      if (performance.now() - started < 59500 || lost || panel.querySelector("pre"))
        throw new Error("Incorrect deadline");
      await reportLatency();
      refresh();
      await waitForPanel("retry", () => panel.querySelector("pre")?.textContent === expected);
      if (session()?.sessionId !== id) throw new Error("Unexpected reconnect");
    } else {
      await waitForPanel("loss", () =>
        lost && !session() && panel.querySelector("[role=alert]") && !panel.querySelector("pre"),
      );
      await reportLatency();
    }
    async function reportLatency() {
      const elapsed = Math.round(performance.now() - started);
      await fetch("/elapsed/" + elapsed, { method: "POST" });
    }
  } finally {
    stop();
  }
}

async function expectCancelled(operation) {
  try {
    await operation;
  } catch (error) {
    if (error?.code === "cancelled") return;
    throw error;
  }
  throw new Error("Unexpected memory result");
}

async function checkAttachmentPty(environment, pasted) {
  stage = "attachmentpty";
  if (pasted.length !== 2 || pasted.some((text) =>
    !/^\/tmp\/voktty-attachments-65534\/[a-f0-9]{64}\.png $/.test(text)))
    throw new Error("Missing remote PNG path");
  let output = "";
  const decoder = new TextDecoder();
  const pty = await openPty(160, 24, {
    onData(bytes) {
      output = (output + decoder.decode(bytes, { stream: true })).slice(-8192);
    },
  }, environment.root, false, undefined, undefined, {
    ...environment,
    connection: { ...environment.connection, multiplexerMode: "none" },
  });
  try {
    // Read the two pasted paths as data. The fixture supplies Enter separately.
    await pty.write("printf 'READY_%s\\n' PNG; read -r file image && cmp sample.png \"$file\" && sha256sum -- \"$file\" \"$image\"\r");
    await waitForPanel(stage, () => output.includes("READY_PNG"));
    for (const text of pasted) await pty.write(text);
    await pty.write("\r");
    await waitForPanel(stage, () => pasted.every((text) => {
      const path = text.trimEnd();
      const digest = path.slice(-68, -4);
      return output.includes(digest + "  " + path);
    }));
  } finally {
    await pty.close();
  }
}

let stage = "registration";
async function chooseDirectShell(connection, probe, refresh) {
  const panel = document.body.appendChild(document.createElement("div"));
  const root = createRoot(panel);
  const updated = Promise.withResolvers();
  let selection;
  try {
    flushSync(() => root.render(createElement(SshSessionPickerModal, {
      open: true, connection, probe,
      refresh: () => {
        updated.resolve(refresh());
        return updated.promise;
      },
      onOpenChange() {},
      onSelect: (action) => { selection = { action }; },
    })));
    const buttons = () => [...document.querySelectorAll('[role="dialog"] button')];
    const reload = await waitForPanel("muxrefresh", () =>
      buttons().find((button) => button.title === t("ssh.sessionPicker.refresh")));
    reload.click();
    await updated.promise;
    const direct = buttons().find((button) =>
      button.textContent.trim() === t("ssh.sessionPicker.directShell"));
    direct.click();
    if (selection?.action !== "none") throw new Error("Missing direct shell selection");
    return selection;
  } finally {
    root.unmount();
    panel.remove();
  }
}

const passwordField = () => document.querySelector('[role="dialog"] input[type="password"]');

async function answerKeyPrompt(profile, answer, settled, step) {
  const field = await waitForPanel(step, () => passwordField() || settled());
  if (settled()) {
    stage = step + "early";
    throw new Error("SSH operation ended before prompt");
  }
  stage = step + "identity";
  if (field.value || !field.closest('[role="dialog"]').textContent.includes(profile.identityFile))
    throw new Error("Unexpected SSH prompt");
  if (answer === null) {
    field.form.querySelector('button[type="button"]').click();
  } else {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(field, answer);
    flushSync(() => field.dispatchEvent(new Event("input", { bubbles: true })));
    field.form.querySelector('button[type="submit"]').click();
  }
  await waitForPanel("keydismiss", () => !field.isConnected);
}

async function checkEncryptedProject(environment, reopened) {
  const { root: path, sessionId, connection } = environment;
  const current = () => remoteSessions.snapshot().some((entry) =>
    entry.sessionId === sessionId && entry.key.profileId === connection.id && !entry.closing);
  stage = "encryptedmemory";
  const client = createNativeMemoryPresentation(createRemoteMemoryTransport({
    path, environment, source: "terminal:encrypted",
  }));
  try {
    const selection = await client.select(path, environment, { inspectAncestors: true });
    await client.inspect(selection);
    const snapshot = await client.documents(selection, path);
    if (!snapshot.filesRead || snapshot.root !== path || !current())
      throw new Error("Missing encrypted project kit");
  } finally {
    await client.close();
  }

  await invoke("workspace_authorize", { path, workspace: { kind: "local" } });
  let visible = true;
  const pasted = [];
  const upload = () => uploadAttachments(sessionId, [path + "/sample.png"],
    () => visible && current(), (text) => {
      pasted.push(text);
      return true;
    });
  const clipboard = () => clipboardAttachment(environment, () => visible && current());
  if (reopened) {
    // Repeated pre-auth cancellations accumulate OpenSSH source penalties.
    const transfer = await (await fetch("/prior")).text() ? clipboard : upload;
    async function switchPanel() {
      await waitForPanel("switchpanel", passwordField);
      visible = false;
      await waitForPanel("switchdismiss", () => !passwordField());
    }
    const [cancelled] = await Promise.all([transfer(), switchPanel()]);
    if (cancelled || pasted.length || !current()) throw new Error("Attachment survived panel switch");
    visible = true;
  }
  for (const transfer of [upload, clipboard]) {
    let settled = false;
    const step = transfer === upload ? "fileprompt" : "imageprompt";
    async function confirmTransfer() {
      await answerKeyPrompt(connection, "fixture only", () => settled, step);
      await waitForPanel("transfer", () => settled || passwordField());
      if (!settled || passwordField()) throw new Error("Repeated attachment prompt");
    }
    const [value] = await Promise.all([
      transfer().finally(() => { settled = true; }), confirmTransfer(),
    ]);
    if (!value) throw new Error("Missing encrypted attachment");
    if (typeof value === "string") pasted.push(value);
  }
  await checkAttachmentPty(environment, pasted);
}

async function checkEncryptedManager(path) {
  const profile = {
    id: "encrypted", name: "Encrypted fixture", host: "127.0.0.2",
    user: "memoryfixture", authType: "key", identityFile: "/tmp/fixture/managed key",
    initialDirectory: path, multiplexerMode: "ask",
  };
  const panel = document.body.appendChild(document.createElement("div"));
  const root = createRoot(panel);
  flushSync(() => root.render(createElement(SshPromptDialog)));
  try {
    for (const answers of [[null], ["incorrect", "fixture only"], ["fixture only"]]) {
      stage = "encrypted";
      let held;
      let environment;
      let settled = false;
      let failure;
      const opening = connectWithSessionPicker(
        profile, false, () => true,
        (probe, refresh) => chooseDirectShell(profile, probe, refresh),
        async (selected) => {
          held = await openHeldRemoteSession("workspace", selected.id, selected, path);
          const decoder = new TextDecoder();
          let output = "";
          environment = { kind: "ssh", connection: selected, root: path, sessionId: held.session_id };
          const pty = await openPty(100, 24, {
            onData(bytes) {
              output = (output + decoder.decode(bytes, { stream: true })).slice(-4096);
            },
          }, path, false, undefined, undefined, environment);
          try {
            await pty.write("printf 'MANAGED_%s\\n' READY\r");
            await waitForPanel("managedpty", () => output.includes("MANAGED_READY"));
          } finally {
            await pty.close();
          }
        },
      ).catch((error) => { failure = error; }).finally(() => { settled = true; });
      try {
        for (const answer of answers) {
          await answerKeyPrompt(profile, answer, () => settled,
            answer === null ? "cancelprompt" : answers.length === 1 ? "reopenprompt" : "retryprompt");
        }
        await waitForPanel("keycount", () => settled || passwordField(), 15000);
        if (!settled || passwordField()) throw new Error("Repeated SSH prompt");
        await opening;
        if (answers[0] === null ? !failure || held : failure || !held)
          throw new Error("Unexpected encrypted connection result");
        if (held) await checkEncryptedProject(environment, answers.length === 1);
      } finally {
        if (held) await closeRemoteSessionById("workspace", held.session_id);
      }
    }
  } finally {
    root.unmount();
    panel.remove();
  }
}

async function checkTerminalGestures(environment) {
  stage = "gesturewindow";
  await getCurrentWindow().show();
  await getCurrentWindow().setFocus();
  const leafId = 812;
  const panel = document.body.appendChild(document.createElement("div"));
  const root = createRoot(panel);
  let terminal;
  function Pane() {
    const container = useRef(null);
    useTerminalFileDrop();
    const session = useTerminalSession({
      leafId, container, visible: true, workspaceEnv: environment, initialCwd: environment.root,
    });
    useLayoutEffect(() => { terminal = session; }, [session]);
    return createElement("div", {
      ref: container, "data-pane-leaf": leafId,
      style: { position: "fixed", inset: 0, zIndex: 100 },
    });
  }
  try {
    flushSync(() => root.render(createElement(ThemeProvider, null, createElement(Pane))));
    await waitForPanel("gesturepty", () => {
      stage = "gesture" + (terminal?.connectionStatus || "absent");
      return terminal?.connectionStatus === "ready";
    });
    const buffer = () => terminal.getBuffer()?.replace(/\n/g, "") || "";
    terminal.write("printf 'INPUT_%s\\n' READY; read -r image file && cmp sample.png \"$file\" && sha256sum -- \"$image\" \"$file\"\r");
    await waitForPanel("gestureready", () => buffer().includes("INPUT_READY"));
    terminal.focus();
    const paths = () => buffer().match(/\/tmp\/voktty-attachments-65534\/[a-f0-9]{64}\.png/g) ?? [];
    await fetch("/gestures", { method: "POST" });
    await waitForPanel("nativepaste", () => paths().length === 1);
    await fetch("/drag", { method: "POST" });
    const pair = await waitForPanel("nativedrop", () => paths().length === 2 && paths());
    terminal.write("\r");
    await waitForPanel("gesturehash", () => pair.every((path) =>
      buffer().includes(path.slice(-68, -4) + "  " + path)));
  } finally {
    root.unmount();
    disposeSession(leafId);
    panel.remove();
  }
}

async function checkRemote(path) {
  await checkEncryptedManager(path);
  stage = "selection";
  const connection = {
    id: "fixture",
    name: "Fixture",
    host: "127.0.0.1",
    user: "memoryfixture",
    port: 22,
  };
  const environment = { kind: "ssh", connection, root: path };
  const target = {
    path,
    environment,
    source: "terminal:fixture",
  };
  const transport = createRemoteMemoryTransport(target);
  let disconnect = false;
  let received = false;
  let snapshot;
  const client = createNativeMemoryPresentation({
    ...transport,
    async invoke(command, args) {
      const reply = await transport.invoke(command, args);
      if (disconnect && command === "project_memory_documents") {
        // Retire the real session between the SSH reply and presentation.
        received = true;
        await remoteSessions.closeProfile(connection.id);
      }
      return reply;
    },
  });
  try {
    const selection = await client.select(path, environment, {
      inspectAncestors: true,
    });
    await client.inspect(selection);
    stage = "documents";
    snapshot = await client.documents(selection, path);
    if (!snapshot.filesRead || snapshot.root !== path)
      throw new Error("Missing kit");
    stage = "multiplexer";
    const active = () => remoteSessions.snapshot().find(
      (entry) => entry.key.profileId === connection.id && !entry.closing,
    )?.sessionId;
    const sessionId = active();
    if (sessionId === undefined) throw new Error("Missing SSH session");
    const current = () => active() === sessionId;
    const probe = await invoke("ssh_list_multiplexer_sessions", { sessionId });
    if (!current() || typeof probe.supported !== "boolean" || !Array.isArray(probe.sessions))
      throw new Error("Missing session-bound multiplexer result");
    stage = "attachments";
    await invoke("workspace_authorize", { path, workspace: { kind: "local" } });
    const pasted = [];
    const sent = await uploadAttachments(sessionId, [path + "/sample.png"], current, (text) => {
      pasted.push(text);
      return true;
    });
    if (!sent) throw new Error("Missing file transfer");
    stage = "clipboard";
    pasted.push(await clipboardAttachment({ ...environment, sessionId }, current));
    await checkAttachmentPty({ ...environment, sessionId }, pasted);
    if (!(await (await fetch("/prior")).text())) {
      await checkTerminalGestures({
        ...environment, sessionId, connection: { ...connection, multiplexerMode: "none" },
      });
    }
    stage = "history";
    await expectCancelled(client.history(selection, path, null));
    await checkMemoryPanel(target, snapshot);
    await checkMemoryPanel(
      {
        ...target,
        path: remotePath("voktty-ssh-" + connection.id, path),
        source: "harness:fixture",
      },
      snapshot,
      async (panel) => {
        stage = "disconnect";
        disconnect = true;
        await expectCancelled(client.documents(selection, path));
        await waitForPanel("disconnected", () =>
          panel.querySelector("[role=alert]") && !panel.querySelector("pre"),
        );
      },
    );
    stage = "retired";
    if (!received) throw new Error("Missing late reply");
    await expectCancelled(client.documents(selection, path));
    stage = "cleanup";
  } finally {
    await client.close();
  }
  if (remoteSessions.snapshot().some((entry) => entry.key.profileId === connection.id))
    throw new Error("SSH session reopened");
  await checkMemoryPanel(target, snapshot, (panel) => checkReadFault(panel, target));
  stage = "registration";
}

async function checkView(reader, read, expected) {
  const host = document.body.appendChild(document.createElement("div"));
  const view = createRoot(host);
  try {
    flushSync(() =>
      view.render(createElement(TeamMemoryHistory, { reader, read })),
    );
    host.querySelector("details").open = true;
    const select = host.querySelector("select");
    select.value = "compaction";
    flushSync(() =>
      select.dispatchEvent(new Event("change", { bubbles: true })),
    );
    const target = host.querySelector("input");
    Object.getOwnPropertyDescriptor(
      HTMLInputElement.prototype,
      "value",
    ).set.call(target, "worker");
    flushSync(() =>
      target.dispatchEvent(new Event("input", { bubbles: true })),
    );
    host.querySelector("button").click();
    for (let attempt = 0; attempt < 100; attempt++) {
      if (host.querySelector("code")?.title === expected) return;
      if (host.querySelector("[role=alert]")) break;
      await new Promise((resolve) => setTimeout(resolve, 75));
    }
    throw new Error("Missing observation in the history view");
  } finally {
    view.unmount();
    host.remove();
  }
}

async function checkHistory(project) {
  const expected = await (await fetch("/prior")).text();
  const reader = captureTeamHistoryReader(
    "reader",
    project,
    () => true,
    () => () => {},
  );
  const client = createNativeMemoryPresentation();
  try {
    const selection = await client.select(
      project,
      { kind: "local" },
      { inspectAncestors: true },
    );
    const stream = {
      reader,
      kind: "compaction",
      consumer: "reviewer",
      target: "worker",
    };
    const page = await client.history(selection, project, null, stream);
    if (
      page.retained !== Number(Boolean(expected)) ||
      (page.items[0]?.id ?? "") !== expected
    )
      throw new Error("Incorrect team history");
    const other = await client.history(selection, project, null, {
      ...stream,
      consumer: "other",
    });
    const shared = await client.history(selection, project, null);
    if (other.retained || shared.retained)
      throw new Error("History crossed scopes");
    if (expected) {
      await checkView(
        reader,
        (cursor, query) => client.history(selection, project, cursor, query),
        expected,
      );
    }
  } finally {
    await client.close();
  }
}

function Bridge() {
  useControlBridge({
    ready: true,
    tabsRef: { current: [] },
    activeTabIdRef: { current: 0 },
    activeSpaceIdRef: { current: null },
    onOpen: () => null,
  });
  return null;
}

async function register() {
  const projectPath = await (await fetch("/project")).text();
  await checkMemoryPanel({
    path: projectPath, environment: { kind: "local" }, source: "terminal:local",
  });
  if ((await (await fetch("/ssh")).text()) === "yes") await checkRemote(projectPath);
  for (const name of ["worker", "reader"]) {
    const agentToken = generateAgentToken();
    const registered = await registerLiveAgentWithControl({
      sessionId: name,
      agentName: name,
      agentToken,
      projectPath,
      role: "roles/dev.md",
      isOrchestrator: false,
      permissions: { canManageAgents: false },
      launchedAt: new Date().toISOString(),
    });
    if (!registered) throw new Error("Fixture registration failed");
    if (name === "worker") {
      beginTeamCompaction(name, () => true);
    } else {
      await checkHistory(projectPath);
      await fetch("/ready", { method: "POST", body: agentToken });
    }
  }
}

createRoot(document.getElementById("root")).render(createElement(Bridge));
register().catch(() => fetch("/failed/" + stage, { method: "POST" }));
