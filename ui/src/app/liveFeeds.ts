import type { LogEntry, McpCallRecord, UpdateProgressEvent } from '../types/api';
import { createValueStore, type ValueStore } from '../store/valueStore';

/** Live log buffer size kept in the UI (the backend keeps its own, larger ring). */
export const LIVE_LOG_LIMIT = 500;
/** The dashboard console only renders the newest entries. */
export const DASHBOARD_LOG_LIMIT = 200;
/** MCP audit records kept in the UI (newest first). */
export const MCP_RECORD_LIMIT = 200;

export interface LiveFeeds {
  logs: ValueStore<LogEntry[]>;
  mcpRecords: ValueStore<McpCallRecord[]>;
  updateProgress: ValueStore<UpdateProgressEvent | null>;
}

export function createLiveFeeds(): LiveFeeds {
  return {
    logs: createValueStore<LogEntry[]>([]),
    mcpRecords: createValueStore<McpCallRecord[]>([]),
    updateProgress: createValueStore<UpdateProgressEvent | null>(null),
  };
}

/** Appends a `log-appended` entry, ignoring duplicates by id and keeping the newest entries. */
export function appendLogEntry(prev: LogEntry[], entry: LogEntry): LogEntry[] {
  if (prev.some((x) => x.id === entry.id)) return prev;
  const next = [...prev, entry];
  return next.length > LIVE_LOG_LIMIT ? next.slice(-LIVE_LOG_LIMIT) : next;
}

/** Applies an `mcp-activity-updated` record: replace in place by id, otherwise prepend. */
export function upsertMcpRecord(prev: McpCallRecord[], record: McpCallRecord): McpCallRecord[] {
  const idx = prev.findIndex((x) => x.id === record.id);
  if (idx >= 0) {
    const copy = [...prev];
    copy[idx] = record;
    return copy;
  }
  return [record, ...prev].slice(0, MCP_RECORD_LIMIT);
}

/** Calls that still need the user's attention (sidebar badge). */
export function mcpAttentionCount(records: McpCallRecord[]): number {
  let count = 0;
  for (const r of records) {
    if (r.status === 'pending_approval' || r.status === 'running') count += 1;
  }
  return count;
}
