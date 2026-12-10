import React, { useCallback, useEffect, useMemo, useState } from 'react';
import {
  Check,
  ChevronDown,
  ChevronRight,
  Code2,
  ShieldAlert,
  Trash2,
  X,
} from 'lucide-react';
import type {
  AppConfig,
  McpCallRecord,
  McpCallStatus,
  McpConnectionInfo,
} from '../types/api';
import type { Translations } from '../i18n/translations';
import {
  approveMcpCall,
  clearMcpActivity,
  getMcpConnectionInfo,
  rejectMcpCall,
} from '../api/tauri';
import { DarkSelect, type DarkSelectOption } from './DarkSelect';
import { formatMcpRecordError, formatUserError } from '../i18n/errorMessages';
import { formatClockTime } from '../lib/datetime';
import { useCopyFeedback } from '../lib/useCopyFeedback';
import { CopyIcon, copyLabel } from './CopyIcon';
import type { CopyState } from '../lib/useCopyFeedback';

interface McpPageProps {
  config: AppConfig;
  records: McpCallRecord[];
  t: Translations;
  onSaveConfig: (next: AppConfig) => Promise<void>;
  onRecordsChange: (updater: (prev: McpCallRecord[]) => McpCallRecord[]) => void;
}

const MCP_STATUS_RANK: Record<McpCallStatus, number> = {
  pending_approval: 0,
  running: 1,
  completed: 2,
  rejected: 2,
  error: 2,
};

/**
 * Applies an approve/reject IPC reply without regressing state: the backend emits
 * `mcp-activity-updated` (running -> completed) independently, and for fast tools those events
 * can land before the reply, which still carries `running`.
 */
export function mergeMcpDecision(current: McpCallRecord, reply: McpCallRecord): McpCallRecord {
  return MCP_STATUS_RANK[current.status] > MCP_STATUS_RANK[reply.status] ? current : reply;
}

interface McpAuditRowProps {
  rec: McpCallRecord;
  expanded: boolean;
  copyStatus: CopyState;
  t: Translations;
  onToggle: (id: string) => void;
  onCopyReplay: (rec: McpCallRecord) => void;
}

/**
 * One audit-feed entry. Memoized because the feed holds up to 200 records and re-renders on
 * every live `mcp-activity-updated` event, expand toggle and copy feedback; records are
 * replaced (never mutated) on update, so unchanged rows can skip rendering.
 */
const McpAuditRow = React.memo(
  ({ rec, expanded, copyStatus, t, onToggle, onCopyReplay }: McpAuditRowProps) => (
    <div className="mcp-audit-item">
      <button type="button" className="mcp-audit-summary" onClick={() => onToggle(rec.id)}>
        {expanded ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
        <span className="log-ts">{formatClockTime(rec.timestamp, t.locale)}</span>
        <strong style={{ fontFamily: 'var(--font-mono)', fontSize: 12.5 }}>{rec.tool_name}</strong>
        <span className="compact-tags">
          {rec.target_service && <span className="meta-tag">{rec.target_service}</span>}
          {rec.model_id && <span className="meta-tag">{rec.model_id}</span>}
          {rec.gpu && <span className="meta-tag warn">{rec.gpu}</span>}
        </span>
        <span style={{ marginLeft: 'auto', display: 'inline-flex', alignItems: 'center', gap: 8 }}>
          {rec.duration_ms != null && (
            <span style={{ fontSize: 11.5, color: 'var(--text-muted)' }}>{rec.duration_ms}ms</span>
          )}
          <span className={`mcp-status-pill ${rec.status}`}>{t.mcp.status[rec.status]}</span>
        </span>
      </button>

      {expanded && (
        <div className="mcp-audit-details">
          <div className="field">
            <label>{t.mcp.argumentsLabel}</label>
            <pre className="code-block" style={{ fontSize: 11.5 }}>
              {rec.arguments_preview || '{}'}
            </pre>
          </div>
          {rec.result_preview && (
            <div className="field">
              <label>{t.mcp.resultLabel}</label>
              <pre className="code-block" style={{ fontSize: 11.5 }}>
                {rec.result_preview}
              </pre>
            </div>
          )}
          {rec.error && (
            <div className="service-error-box" data-testid="mcp-record-error">
              {formatMcpRecordError(rec.error, t)}
            </div>
          )}
          {rec.replay_recipe != null && (
            <div className="field">
              <label>
                <span>{t.mcp.replayLabel}</span>
                <button type="button" className="btn btn-sm" onClick={() => onCopyReplay(rec)}>
                  <CopyIcon status={copyStatus} t={t} size={12} />
                  {copyLabel(copyStatus, t.snippets.copy, t.snippets.copied, t)}
                </button>
              </label>
              <pre className="code-block" style={{ fontSize: 11.5 }}>
                {JSON.stringify(rec.replay_recipe, null, 2)}
              </pre>
            </div>
          )}
        </div>
      )}
    </div>
  )
);
McpAuditRow.displayName = 'McpAuditRow';

export const McpPage: React.FC<McpPageProps> = ({
  config,
  records,
  t,
  onSaveConfig,
  onRecordsChange,
}) => {
  const [connInfo, setConnInfo] = useState<McpConnectionInfo | null>(null);
  const [showSnippet, setShowSnippet] = useState(false);
  const { copy: copyText, statusFor } = useCopyFeedback(1600);
  const [toolFilter, setToolFilter] = useState<string>('all');
  const [statusFilter, setStatusFilter] = useState<'all' | McpCallStatus>('all');
  const [expandedIds, setExpandedIds] = useState<Record<string, boolean>>({});
  const [busyCallIds, setBusyCallIds] = useState<ReadonlySet<string>>(() => new Set());
  const [callError, setCallError] = useState<string | null>(null);
  const [portDraft, setPortDraft] = useState<string>(String(config.mcp_port ?? 8766));
  const [savingPort, setSavingPort] = useState(false);
  const [portError, setPortError] = useState<string | null>(null);

  const mcpEnabled = config.mcp_enabled ?? true;
  const mcpPort = config.mcp_port ?? 8766;
  const requireApproval = config.mcp_require_approval ?? false;

  useEffect(() => {
    setPortDraft(String(mcpPort));
  }, [mcpPort]);

  useEffect(() => {
    void getMcpConnectionInfo()
      .then(setConnInfo)
      .catch(() => {});
  }, [config.api_port, mcpPort, mcpEnabled, requireApproval]);

  const pendingCalls = useMemo(
    () => records.filter((r) => r.status === 'pending_approval'),
    [records]
  );

  const toolOptions: DarkSelectOption[] = useMemo(() => {
    const names = Array.from(new Set(records.map((r) => r.tool_name))).sort();
    return [
      { value: 'all', label: t.mcp.allTools },
      ...names.map((n) => ({ value: n, label: n })),
    ];
  }, [records, t.mcp.allTools]);

  const statusOptions: DarkSelectOption[] = [
    { value: 'all', label: t.mcp.allStatuses },
    { value: 'pending_approval', label: t.mcp.status.pending_approval },
    { value: 'running', label: t.mcp.status.running },
    { value: 'completed', label: t.mcp.status.completed },
    { value: 'rejected', label: t.mcp.status.rejected },
    { value: 'error', label: t.mcp.status.error },
  ];

  const filteredRecords = useMemo(() => {
    return records.filter((r) => {
      if (toolFilter !== 'all' && r.tool_name !== toolFilter) return false;
      if (statusFilter !== 'all' && r.status !== statusFilter) return false;
      return true;
    });
  }, [records, toolFilter, statusFilter]);

  // Config toggles and Clear are fire-and-forget from the UI; surface a failure as the same
  // localized error box approve/reject use instead of an unhandled rejection.
  const runAction = async (action: () => Promise<void>) => {
    setCallError(null);
    try {
      await action();
    } catch (err) {
      setCallError(formatUserError(err, t));
    }
  };

  const handleToggleEnabled = () =>
    runAction(() => onSaveConfig({ ...config, mcp_enabled: !mcpEnabled }));

  const handleToggleApproval = (nextReq: boolean) =>
    runAction(() => onSaveConfig({ ...config, mcp_require_approval: nextReq }));

  const handleApplyPort = async (e: React.FormEvent) => {
    e.preventDefault();
    const parsed = Number(portDraft);
    if (!Number.isInteger(parsed) || parsed < 1024 || parsed > 65535) {
      setPortError('1024–65535');
      return;
    }
    if (parsed === mcpPort) {
      setPortError(null);
      return;
    }
    setSavingPort(true);
    setPortError(null);
    try {
      await onSaveConfig({ ...config, mcp_port: parsed });
    } catch (err) {
      setPortError(formatUserError(err, t));
      setPortDraft(String(mcpPort));
    } finally {
      setSavingPort(false);
    }
  };

  const decideCall = async (
    callId: string,
    decide: (id: string) => Promise<McpCallRecord>
  ) => {
    if (busyCallIds.has(callId)) return;
    setBusyCallIds((prev) => new Set(prev).add(callId));
    setCallError(null);
    try {
      const updated = await decide(callId);
      onRecordsChange((prev) =>
        prev.map((r) => (r.id === callId ? mergeMcpDecision(r, updated) : r))
      );
    } catch (err) {
      setCallError(formatUserError(err, t));
    } finally {
      setBusyCallIds((prev) => {
        const next = new Set(prev);
        next.delete(callId);
        return next;
      });
    }
  };

  const handleApprove = (callId: string) => decideCall(callId, approveMcpCall);

  const handleReject = (callId: string) =>
    decideCall(callId, (id) => rejectMcpCall(id, 'Rejected from UI'));

  const handleClear = () =>
    runAction(async () => {
      await clearMcpActivity();
      onRecordsChange(() => []);
    });

  // Stable callbacks so memoized audit rows only re-render when their own props change.
  const toggleExpand = useCallback((id: string) => {
    setExpandedIds((prev) => ({ ...prev, [id]: !prev[id] }));
  }, []);

  const copyReplay = useCallback(
    (rec: McpCallRecord) =>
      void copyText(JSON.stringify(rec.replay_recipe, null, 2), `replay-${rec.id}`),
    [copyText]
  );

  const stdioCmd = connInfo
    ? `${connInfo.stdio_command} ${connInfo.stdio_args.join(' ')}`
    : 'colab-dashboard --mcp';

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 16, flex: 1, minHeight: 0 }}>
      <div className="section-header">
        <h2>{t.mcp.title}</h2>
      </div>

      {/* Top Controls & Connection Info */}
      <div className="card" data-tour="mcp-controls" style={{ gap: 12 }}>
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 12,
            flexWrap: 'wrap',
          }}
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: 14, flexWrap: 'wrap' }}>
            <div style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
              <span style={{ fontSize: 12.5, fontWeight: 600 }}>{t.mcp.enabledLabel}</span>
              <button
                type="button"
                role="switch"
                aria-checked={mcpEnabled}
                className={`switch ${mcpEnabled ? 'on' : ''}`}
                onClick={() => void handleToggleEnabled()}
                aria-label={t.mcp.enabledLabel}
              />
            </div>

            <div className="tabs">
              <button
                type="button"
                className={`tab-btn ${!requireApproval ? 'active' : ''}`}
                onClick={() => void handleToggleApproval(false)}
              >
                {t.mcp.modeDirect}
              </button>
              <button
                type="button"
                className={`tab-btn ${requireApproval ? 'active' : ''}`}
                onClick={() => void handleToggleApproval(true)}
              >
                {t.mcp.modeApproval}
              </button>
            </div>

            <form
              onSubmit={(e) => void handleApplyPort(e)}
              style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}
            >
              <span style={{ fontSize: 12, color: 'var(--text-muted)' }}>{t.mcp.portLabel}</span>
              <input
                className="input"
                type="number"
                min={1024}
                max={65535}
                value={portDraft}
                onChange={(e) => setPortDraft(e.target.value)}
                aria-label={t.mcp.portLabel}
                style={{ width: 84, fontFamily: 'var(--font-mono)', fontSize: 12, padding: '5px 8px' }}
              />
              <button
                type="submit"
                className="btn btn-sm"
                disabled={savingPort || Number(portDraft) === mcpPort}
              >
                {t.mcp.applyPort}
              </button>
            </form>
          </div>

          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => setShowSnippet((v) => !v)}
            >
              <Code2 size={13} />
              {showSnippet ? t.mcp.hideSnippet : t.mcp.showSnippet}
            </button>
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={!connInfo}
              onClick={() => connInfo && void copyText(connInfo.config_snippet_json, 'snippet')}
            >
              <CopyIcon status={statusFor('snippet')} t={t} />
              {copyLabel(statusFor('snippet'), t.mcp.copySnippet, t.mcp.snippetCopied, t)}
            </button>
          </div>
        </div>

        {/* HTTP & Stdio Endpoints */}
        {portError && (
          <div className="service-error-box" role="alert" data-testid="mcp-port-error">
            {portError}
          </div>
        )}
        <div className="row-2">
          <div className="toggle-row">
            <span style={{ fontSize: 12, color: 'var(--text-muted)' }}>{t.mcp.httpEndpoint}</span>
            <button
              type="button"
              className="btn btn-ghost btn-sm"
              style={{ fontFamily: 'var(--font-mono)', fontSize: 11.5 }}
              onClick={() => connInfo && void copyText(connInfo.http_url, 'http')}
            >
              <span>{connInfo?.http_url ?? `http://127.0.0.1:${mcpPort}/mcp`}</span>
              <CopyIcon status={statusFor('http')} t={t} size={12} />
            </button>
          </div>

          <div className="toggle-row">
            <span style={{ fontSize: 12, color: 'var(--text-muted)' }}>{t.mcp.stdioCommand}</span>
            <button
              type="button"
              className="btn btn-ghost btn-sm"
              style={{ fontFamily: 'var(--font-mono)', fontSize: 11.5, maxWidth: 320 }}
              onClick={() => void copyText(stdioCmd, 'stdio')}
            >
              <span style={{ overflow: 'hidden', textOverflow: 'ellipsis' }}>{stdioCmd}</span>
              <CopyIcon status={statusFor('stdio')} t={t} size={12} />
            </button>
          </div>
        </div>

        {showSnippet && connInfo && (
          <pre className="code-block" style={{ margin: 0 }}>
            {connInfo.config_snippet_json}
          </pre>
        )}
      </div>

      {callError && (
        <div className="service-error-box" role="alert">
          {callError}
        </div>
      )}

      {/* Pending Approval Gate */}
      {pendingCalls.length > 0 && (
        <div className="card mcp-pending-card">
          <div style={{ display: 'flex', alignItems: 'center', gap: 8, color: '#fbbf24' }}>
            <ShieldAlert size={16} />
            <strong style={{ fontSize: 13.5 }}>
              {t.mcp.pendingTitle} ({pendingCalls.length})
            </strong>
          </div>

          <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
            {pendingCalls.map((call) => (
              <div key={call.id} className="mcp-pending-row">
                <div style={{ display: 'flex', flexDirection: 'column', gap: 4, minWidth: 0, flex: 1 }}>
                  <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
                    <strong style={{ fontFamily: 'var(--font-mono)', fontSize: 13 }}>
                      {call.tool_name}
                    </strong>
                    {call.target_service && <span className="meta-tag">{call.target_service}</span>}
                    {call.model_id && <span className="meta-tag">{call.model_id}</span>}
                    {call.gpu && <span className="meta-tag warn">{call.gpu}</span>}
                  </div>
                  <pre className="code-block" style={{ padding: '7px 10px', fontSize: 11.5 }}>
                    {call.arguments_preview}
                  </pre>
                </div>

                <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexShrink: 0 }}>
                  <button
                    type="button"
                    className="btn btn-success btn-sm"
                    disabled={busyCallIds.has(call.id)}
                    onClick={() => void handleApprove(call.id)}
                  >
                    <Check size={13} />
                    {t.mcp.approve}
                  </button>
                  <button
                    type="button"
                    className="btn btn-danger-soft btn-sm"
                    disabled={busyCallIds.has(call.id)}
                    onClick={() => void handleReject(call.id)}
                  >
                    <X size={13} />
                    {t.mcp.reject}
                  </button>
                </div>
              </div>
            ))}
          </div>
        </div>
      )}

      {/* Live Filterable MCP Audit Feed */}
      <div
        className="console-card"
        data-tour="mcp-feed"
        style={{ display: 'flex', flexDirection: 'column', flex: 1, minHeight: 280 }}
      >
        <div className="console-header">
          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            <strong style={{ fontSize: 13 }}>{t.mcp.auditTitle}</strong>
            <div style={{ width: 170 }}>
              <DarkSelect
                value={toolFilter}
                options={toolOptions}
                onChange={setToolFilter}
                ariaLabel={t.mcp.allTools}
              />
            </div>
            <div style={{ width: 160 }}>
              <DarkSelect
                value={statusFilter}
                options={statusOptions}
                onChange={(v) => setStatusFilter(v as 'all' | McpCallStatus)}
                ariaLabel={t.mcp.allStatuses}
              />
            </div>
          </div>

          <button type="button" className="btn btn-sm" onClick={() => void handleClear()}>
            <Trash2 size={12} />
            {t.mcp.clearAudit}
          </button>
        </div>

        <div className="mcp-audit-list">
          {filteredRecords.length === 0 ? (
            records.length > 0 ? (
              <div className="empty-state compact" data-testid="mcp-empty-filtered">
                <span>{t.mcp.emptyFiltered}</span>
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => {
                    setToolFilter('all');
                    setStatusFilter('all');
                  }}
                >
                  {t.mcp.resetFilters}
                </button>
              </div>
            ) : (
              <div className="empty-state compact" data-testid="mcp-empty">
                <span className="empty-state-title">
                  {mcpEnabled ? t.mcp.emptyAuditTitle : t.mcp.emptyAudit}
                </span>
                <span>{mcpEnabled ? t.mcp.emptyAuditHint : t.mcp.emptyAuditDisabled}</span>
              </div>
            )
          ) : (
            filteredRecords.map((rec) => (
              <McpAuditRow
                key={rec.id}
                rec={rec}
                expanded={Boolean(expandedIds[rec.id])}
                copyStatus={statusFor(`replay-${rec.id}`)}
                t={t}
                onToggle={toggleExpand}
                onCopyReplay={copyReplay}
              />
            ))
          )}
        </div>
      </div>
    </div>
  );
};
