import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { IS_LINUX, IS_MAC } from "@/lib/platform";
import { useTranslation } from "@/modules/i18n";
import {
  getLiveAgentBySessionId,
  listLiveAgents,
  subscribeTeamRegistry,
} from "@/modules/teams/lib/agentRegistry";
import type { LiveAgentSession } from "@/modules/teams/types";

type Props = {
  project: string;
  sessionId: string;
  agent: string;
  taskId: string;
};

function local(session: LiveAgentSession) {
  return (
    !session.isRemote &&
    !session.remoteConnectionId &&
    (!session.host || session.host === "local")
  );
}

export default function ReservationCheck({
  project,
  sessionId,
  agent,
  taskId,
}: Props) {
  const { t } = useTranslation();
  const readLead = () => getLiveAgentBySessionId(sessionId);
  const readWorker = () => {
    const matches = listLiveAgents(project).filter(
      (entry) => entry.agentName === agent,
    );
    return matches.length === 1 ? matches[0] : undefined;
  };
  const lead = useSyncExternalStore(subscribeTeamRegistry, readLead);
  const worker = useSyncExternalStore(subscribeTeamRegistry, readWorker);
  const generation = useRef(0);
  const [status, setStatus] = useState<
    "idle" | "checking" | "matched" | "unknown"
  >("idle");
  useEffect(() => {
    if (!lead || !worker) return;
    setStatus("idle");
    return () => {
      generation.current++;
    };
  }, [lead, worker]);

  if (
    (!IS_LINUX && !IS_MAC) ||
    !project.startsWith("/") ||
    project.startsWith("//") ||
    !lead?.isOrchestrator ||
    lead.projectPath !== project ||
    !local(lead) ||
    !worker ||
    worker === lead ||
    !local(worker)
  )
    return null;

  const check = async () => {
    if (readLead() !== lead || readWorker() !== worker) return;
    const attempt = ++generation.current;
    setStatus("checking");
    const matched = await invoke<boolean>("control_check_reservation", {
      input: {
        project,
        sessionId,
        agentToken: lead.agentToken,
        workerSessionId: worker.sessionId,
        agent,
        taskId,
      },
    }).catch(() => false);
    if (
      attempt === generation.current &&
      readLead() === lead &&
      readWorker() === worker
    )
      setStatus(matched === true ? "matched" : "unknown");
  };

  return (
    <div className="mt-2 space-y-1">
      <button
        type="button"
        className="underline"
        disabled={status === "checking"}
        onClick={check}
      >
        {t("teams.reviewSplit.checkReservation")}
      </button>
      <p role="status">
        {status === "checking" && t("teams.reviewSplit.checkingReservation")}
        {status === "matched" && t("teams.reviewSplit.reservationMatched")}
        {status === "unknown" && t("teams.reviewSplit.reservationUnknown")}
      </p>
    </div>
  );
}
