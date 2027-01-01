type PromptRequest = {
  id: string;
  message: string;
  confirm: boolean;
  respond: (answer: string | null) => void;
};

let requests: PromptRequest[] = [];
const listeners = new Set<() => void>();

export function currentSshPrompts(): PromptRequest[] {
  return requests;
}

export function subscribeSshPrompts(listener: () => void): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function requestSshPrompt(message: string, confirm: boolean, signal?: AbortSignal): Promise<string | null> {
  if (signal?.aborted) return Promise.resolve(null);
  return new Promise((resolve) => {
    const id = crypto.randomUUID();
    const cancel = () => respond(null);
    const timeout = globalThis.setTimeout(cancel, 120_000);
    const respond = (answer: string | null) => {
      if (!requests.some((request) => request.id === id)) return;
      signal?.removeEventListener("abort", cancel);
      globalThis.clearTimeout(timeout);
      requests = requests.filter((request) => request.id !== id);
      for (const listener of listeners) listener();
      resolve(answer);
    };
    signal?.addEventListener("abort", cancel);
    requests = [...requests, { id, message, confirm, respond }];
    for (const listener of listeners) listener();
  });
}
