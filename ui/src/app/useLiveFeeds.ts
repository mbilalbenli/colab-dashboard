import { useCallback, useState } from 'react';
import type { ServiceId } from '../types/api';
import { clearLogs as clearLogsApi, getLogs, getMcpActivity } from '../api/tauri';
import { createLiveFeeds } from './liveFeeds';

/** Owns the live log / MCP / update-progress stores for one App instance. */
export function useLiveFeeds() {
  const [feeds] = useState(createLiveFeeds);

  const syncLogs = useCallback(async () => {
    try {
      feeds.logs.set(await getLogs(null, 400));
    } catch {
      // ignore log polling error
    }
  }, [feeds]);

  const syncMcp = useCallback(async () => {
    try {
      feeds.mcpRecords.set(await getMcpActivity(200));
    } catch {
      // ignore mcp polling error
    }
  }, [feeds]);

  const clearLogs = useCallback(
    async (service?: ServiceId | null) => {
      await clearLogsApi(service ?? null);
      if (service) {
        feeds.logs.set((prev) => prev.filter((l) => l.service !== service));
      } else {
        feeds.logs.set([]);
      }
    },
    [feeds]
  );

  return { feeds, syncLogs, syncMcp, clearLogs };
}
