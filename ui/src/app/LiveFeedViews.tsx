import React, { useMemo } from 'react';
import type { AppConfig, LogEntry, McpCallRecord, ServiceId } from '../types/api';
import type { Translations } from '../i18n/translations';
import { ConsolePanel, type LogFilter } from '../components/ConsolePanel';
import { useStoreSelector, useStoreValue, type ValueStore } from '../store/valueStore';
import { DASHBOARD_LOG_LIMIT, mcpAttentionCount, type LiveFeeds } from './liveFeeds';
import { LogsPage, McpPage, SettingsPage } from './lazyViews';

// Thin subscribers that read high-frequency feeds from their store, so a live event re-renders
// only the view showing it rather than the whole App tree.

export const DashboardConsole: React.FC<{
  logs: ValueStore<LogEntry[]>;
  filter: LogFilter;
  onFilterChange: (f: LogFilter) => void;
  onClear: () => void;
  t: Translations;
}> = ({ logs: store, filter, onFilterChange, onClear, t }) => {
  const logs = useStoreValue(store);
  const visible = useMemo(() => {
    if (filter === 'all') return logs.slice(-DASHBOARD_LOG_LIMIT);
    return logs.filter((l) => l.service === filter).slice(-DASHBOARD_LOG_LIMIT);
  }, [logs, filter]);
  return (
    <ConsolePanel
      logs={visible}
      filter={filter}
      onFilterChange={onFilterChange}
      onClear={onClear}
      t={t}
    />
  );
};

export const LiveLogsPage: React.FC<{
  logs: ValueStore<LogEntry[]>;
  t: Translations;
  onClearLogs: (service?: ServiceId | null) => Promise<void>;
}> = ({ logs: store, t, onClearLogs }) => {
  const logs = useStoreValue(store);
  return <LogsPage logs={logs} t={t} onClearLogs={onClearLogs} />;
};

export const LiveMcpPage: React.FC<{
  records: ValueStore<McpCallRecord[]>;
  config: AppConfig;
  t: Translations;
  onSaveConfig: (next: AppConfig) => Promise<void>;
}> = ({ records: store, config, t, onSaveConfig }) => {
  const records = useStoreValue(store);
  return (
    <McpPage
      config={config}
      records={records}
      t={t}
      onSaveConfig={onSaveConfig}
      onRecordsChange={store.set}
    />
  );
};

/** Sidebar badge for MCP calls awaiting approval or still running. */
export const McpAttentionBadge: React.FC<{ records: ValueStore<McpCallRecord[]> }> = ({
  records,
}) => {
  const count = useStoreSelector(records, mcpAttentionCount);
  return count > 0 ? <span className="nav-badge">{count}</span> : null;
};

type SettingsPageProps = React.ComponentProps<typeof SettingsPage>;

export const LiveSettingsPage: React.FC<
  Omit<SettingsPageProps, 'updateProgress'> & { feeds: LiveFeeds }
> = ({ feeds, ...props }) => {
  const updateProgress = useStoreValue(feeds.updateProgress);
  return <SettingsPage {...props} updateProgress={updateProgress} />;
};
