import { invoke } from "@tauri-apps/api/core";
import { remoteSessions } from "@/modules/remote/sessionManager";
import {
  shouldPickSshMultiplexer,
  sshMultiplexerSettingsForSelection,
  type SshMultiplexerSelection,
} from "@/modules/ssh/multiplexerSelection";
import {
  probeSshMultiplexer,
  type RemoteMultiplexerProbe,
  type SshConnection,
} from "@/modules/ssh/types";

export type RefreshSessions = () => Promise<RemoteMultiplexerProbe>;

export async function connectWithSessionPicker(
  profile: SshConnection,
  forcePick: boolean,
  current: () => boolean,
  pick: (probe: RemoteMultiplexerProbe, refresh: RefreshSessions) => Promise<SshMultiplexerSelection | null>,
  start: (connection: SshConnection) => Promise<void>,
) {
  const connection = { ...profile, proxy: profile.proxy && { ...profile.proxy } };
  const root = connection.initialDirectory?.trim() || ".";
  const lease = await remoteSessions.acquire({ profileId: connection.id, root }, connection);
  try {
    if (!current()) return;
    const refresh = lease.info.capabilities.includes("exec.run")
      ? () => invoke<RemoteMultiplexerProbe>("ssh_list_multiplexer_sessions", {
          sessionId: lease.info.session_id,
        })
      : () => probeSshMultiplexer(connection);
    const probe = await refresh();
    if (!current()) return;
    if (probe.supported && (forcePick || shouldPickSshMultiplexer(connection, probe))) {
      const selection = await pick(probe, refresh);
      if (!selection || !current()) return;
      Object.assign(connection, sshMultiplexerSettingsForSelection(connection, selection));
    }
    // Keep the pool entry alive until workspace activation takes its own lease.
    await start(connection);
  } finally {
    lease.release();
  }
}
