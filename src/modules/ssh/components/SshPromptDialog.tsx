import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { useTranslation } from "@/modules/i18n";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState, useSyncExternalStore } from "react";
import { currentSshPrompts, requestSshPrompt, subscribeSshPrompts } from "../promptQueue";

type SshPrompt = { id: string; message: string; confirm: boolean };

export function SshPromptDialog() {
  const [prompt] = useSyncExternalStore(subscribeSshPrompts, currentSshPrompts);

  useEffect(() => {
    const pending = new Map<string, AbortController>();
    let active = true;
    const prompts = listen<SshPrompt>("voktty:ssh-prompt", (event) => {
      const { id, message, confirm } = event.payload;
      if (!active || pending.has(id)) return;
      const controller = new AbortController();
      pending.set(id, controller);
      void requestSshPrompt(message, confirm, controller.signal)
        .then((answer) => {
          if (!pending.delete(id)) return;
          return invoke("remote_ssh_prompt_answer", { id, answer });
        })
        .catch(() => undefined);
    });
    const closed = listen<string>("voktty:ssh-prompt-closed", ({ payload: id }) => {
      if (!active) return;
      pending.get(id)?.abort();
      pending.delete(id);
    });
    return () => {
      active = false;
      for (const controller of pending.values()) controller.abort();
      for (const listener of [prompts, closed]) void listener.then((cleanup) => cleanup());
    };
  }, []);

  return prompt ? <PromptForm key={prompt.id} prompt={prompt} /> : null;
}

function PromptForm({ prompt }: { prompt: ReturnType<typeof currentSshPrompts>[number] }) {
  const { t } = useTranslation();
  const [answer, setAnswer] = useState("");
  const { respond } = prompt;

  return (
    <Dialog open onOpenChange={(open) => { if (!open) respond(null); }}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{prompt?.confirm ? t("ssh.prompt.hostKeyTitle") : t("ssh.prompt.authTitle")}</DialogTitle>
          <DialogDescription className="whitespace-pre-wrap break-words">{prompt?.message}</DialogDescription>
        </DialogHeader>
        {!prompt?.confirm && (
          <form onSubmit={(event) => { event.preventDefault(); respond(answer); }}>
            <Input
              type="password"
              autoFocus
              autoComplete="off"
              value={answer}
              onChange={(event) => setAnswer(event.target.value)}
              aria-label={t("ssh.prompt.secretLabel")}
            />
            <DialogFooter className="mt-4">
              <Button type="button" variant="outline" onClick={() => respond(null)}>{t("common.cancel")}</Button>
              <Button type="submit">{t("common.confirm")}</Button>
            </DialogFooter>
          </form>
        )}
        {prompt?.confirm && (
          <DialogFooter>
            <Button variant="outline" onClick={() => respond(null)}>{t("common.reject")}</Button>
            <Button onClick={() => respond("yes")}>{t("common.accept")}</Button>
          </DialogFooter>
        )}
      </DialogContent>
    </Dialog>
  );
}
