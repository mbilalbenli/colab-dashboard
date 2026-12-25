import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  Check,
  Copy,
  Download,
  Pause,
  Play,
  Search,
  ShieldCheck,
  Trash2,
} from 'lucide-react';
import type {
  DiagnosticFormat,
  LogEntry,
  LogLevel,
  ServiceId,
} from '../types/api';
import type { Translations } from '../i18n/translations';
import { formatUserError } from '../i18n/errorMessages';
import { exportDiagnostics, saveDiagnosticsFile } from '../api/tauri';
import { DarkSelect, type DarkSelectOption } from './DarkSelect';
import { LogRow } from './LogRow';

interface LogsPageProps {
  logs: LogEntry[];
  t: Translations;
  onClearLogs: (service?: ServiceId | null) => Promise<void>;
}

const LOG_WINDOW_STEP = 150;


export const LogsPage: React.FC<LogsPageProps> = ({ logs, t, onClearLogs }) => {
  const [serviceFilter, setServiceFilter] = useState<'all' | ServiceId | 'system'>('all');
  const [levelFilter, setLevelFilter] = useState<'all' | LogLevel>('all');
  const [search, setSearch] = useState('');
  const [autoScroll, setAutoScroll] = useState(true);
  const [visibleCount, setVisibleCount] = useState(LOG_WINDOW_STEP);

  const [exportFormat, setExportFormat] = useState<DiagnosticFormat>('markdown');
  const [exporting, setExporting] = useState(false);
  const [exportFeedback, setExportFeedback] = useState<{
    text: string;
    tone: 'success' | 'error';
  } | null>(null);
  const [lastRedacted, setLastRedacted] = useState<number | null>(null);

  const bodyRef = useRef<HTMLDivElement | null>(null);

  const serviceOptions: DarkSelectOption[] = [
    { value: 'all', label: t.logsPage.allServices },
    { value: 'qwen_vl', label: t.services.qwen_vl.title },
    { value: 'flux', label: t.services.flux.title },
    { value: 'video', label: t.services.video.title },
    { value: 'tts_tr', label: t.services.tts_tr.title },
    { value: 'blender', label: t.services.blender.title },
    { value: 'system', label: t.logsPage.systemService },
  ];

  const levelOptions: DarkSelectOption[] = [
    { value: 'all', label: t.logsPage.allLevels },
    { value: 'info', label: 'INFO' },
    { value: 'warn', label: 'WARN' },
    { value: 'error', label: 'ERROR' },
    { value: 'debug', label: 'DEBUG' },
  ];

  const formatOptions: DarkSelectOption[] = [
    { value: 'markdown', label: t.logsPage.formatMarkdown, badge: 'GH' },
    { value: 'log', label: t.logsPage.formatLog },
    { value: 'json', label: t.logsPage.formatJson },
  ];

  const filteredLogs = useMemo(() => {
    const q = search.trim().toLowerCase();
    return logs.filter((entry) => {
      if (serviceFilter === 'system' && entry.service !== null) return false;
      if (
        serviceFilter !== 'all' &&
        serviceFilter !== 'system' &&
        entry.service !== serviceFilter
      ) {
        return false;
      }
      if (levelFilter !== 'all' && entry.level !== levelFilter) return false;
      if (q && !entry.message.toLowerCase().includes(q)) return false;
      return true;
    });
  }, [logs, serviceFilter, levelFilter, search]);

  useEffect(() => {
    setVisibleCount(LOG_WINDOW_STEP);
  }, [serviceFilter, levelFilter, search]);

  const visibleLogs = useMemo(() => {
    if (filteredLogs.length <= visibleCount) return filteredLogs;
    return filteredLogs.slice(filteredLogs.length - visibleCount);
  }, [filteredLogs, visibleCount]);

  const hiddenLogCount = Math.max(0, filteredLogs.length - visibleLogs.length);

  useEffect(() => {
    if (autoScroll && bodyRef.current) {
      bodyRef.current.scrollTop = bodyRef.current.scrollHeight;
    }
  }, [visibleLogs, autoScroll]);

  const exportServiceParam: ServiceId | null =
    serviceFilter !== 'all' && serviceFilter !== 'system' ? serviceFilter : null;

  const handleCopyExport = async () => {
    setExporting(true);
    setExportFeedback(null);
    try {
      const res = await exportDiagnostics(exportFormat, exportServiceParam);
      await navigator.clipboard.writeText(res.content);
      setLastRedacted(res.redacted_count);
      setExportFeedback({ text: t.logsPage.copiedClipboard, tone: 'success' });
    } catch (e) {
      setLastRedacted(null);
      setExportFeedback({ text: formatUserError(e, t), tone: 'error' });
    } finally {
      setExporting(false);
    }
  };

  const handleSaveExport = async () => {
    setExporting(true);
    setExportFeedback(null);
    try {
      const res = await saveDiagnosticsFile(exportFormat, exportServiceParam);
      setLastRedacted(res.redacted_count);
      setExportFeedback({ text: `${t.logsPage.savedTo} ${res.path}`, tone: 'success' });
    } catch (e) {
      setLastRedacted(null);
      setExportFeedback({ text: formatUserError(e, t), tone: 'error' });
    } finally {
      setExporting(false);
    }
  };

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 16, flex: 1, minHeight: 0 }}>
      <div className="section-header">
        <h2>{t.logsPage.title}</h2>
      </div>

      {/* Export Panel */}
      <div className="card" data-tour="logs-export" style={{ padding: 14, gap: 10 }}>
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 12,
            flexWrap: 'wrap',
          }}
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
            <strong style={{ fontSize: 13.5 }}>{t.logsPage.exportTitle}</strong>
            <div style={{ width: 210 }}>
              <DarkSelect
                value={exportFormat}
                options={formatOptions}
                onChange={(v) => setExportFormat(v as DiagnosticFormat)}
                ariaLabel={t.logsPage.formatLabel}
              />
            </div>
          </div>

          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            <button
              type="button"
              className="btn"
              disabled={exporting}
              onClick={handleCopyExport}
            >
              <Copy size={14} />
              {t.logsPage.copyClipboard}
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={exporting}
              onClick={handleSaveExport}
            >
              <Download size={14} />
              {t.logsPage.saveFile}
            </button>
          </div>
        </div>

        {(exportFeedback || lastRedacted !== null) && (
          <div
            style={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 10,
              fontSize: 12,
              color: 'var(--text-secondary)',
              paddingTop: 6,
              borderTop: '1px solid var(--border-subtle)',
              flexWrap: 'wrap',
            }}
          >
            {exportFeedback && (
              <span
                data-testid="logs-export-feedback"
                data-tone={exportFeedback.tone}
                role={exportFeedback.tone === 'error' ? 'alert' : undefined}
                style={{
                  display: 'inline-flex',
                  alignItems: 'center',
                  gap: 6,
                  color: exportFeedback.tone === 'error' ? '#fca5a5' : '#34d399',
                }}
              >
                {exportFeedback.tone === 'error' ? <AlertTriangle size={13} /> : <Check size={13} />}
                <span
                  style={
                    exportFeedback.tone === 'error'
                      ? undefined
                      : { fontFamily: 'var(--font-mono)', fontSize: 11.5 }
                  }
                >
                  {exportFeedback.text}
                </span>
              </span>
            )}
            {lastRedacted !== null && (
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5, color: '#94a3b8' }}>
                <ShieldCheck size={13} color="#10b981" />
                {lastRedacted} {t.logsPage.redactedCount}
              </span>
            )}
          </div>
        )}
      </div>

      {/* Filter Bar + Log Viewer */}
      <div
        className="console-card"
        style={{ display: 'flex', flexDirection: 'column', flex: 1, minHeight: 340 }}
      >
        <div className="console-header" data-tour="logs-filters">
          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap', flex: 1 }}>
            <div style={{ width: 172 }}>
              <DarkSelect
                value={serviceFilter}
                options={serviceOptions}
                onChange={(v) => setServiceFilter(v as 'all' | ServiceId | 'system')}
                ariaLabel={t.logsPage.serviceFilter}
              />
            </div>
            <div style={{ width: 135 }}>
              <DarkSelect
                value={levelFilter}
                options={levelOptions}
                onChange={(v) => setLevelFilter(v as 'all' | LogLevel)}
                ariaLabel={t.logsPage.levelFilter}
              />
            </div>
            <div style={{ position: 'relative', flex: '1 1 180px', maxWidth: 280 }}>
              <Search
                size={13}
                style={{
                  position: 'absolute',
                  left: 10,
                  top: '50%',
                  transform: 'translateY(-50%)',
                  color: 'var(--text-muted)',
                  pointerEvents: 'none',
                }}
              />
              <input
                className="input"
                aria-label={t.logsPage.searchPlaceholder}
                style={{ paddingLeft: 30, height: 34 }}
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                placeholder={t.logsPage.searchPlaceholder}
              />
            </div>
          </div>

          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <button
              type="button"
              className="btn btn-sm"
              aria-pressed={autoScroll}
              onClick={() => setAutoScroll((v) => !v)}
            >
              {autoScroll ? <Pause size={12} /> : <Play size={12} />}
              {autoScroll ? t.logsPage.pauseScroll : t.logsPage.resumeScroll}
            </button>

            <button
              type="button"
              className="btn btn-sm"
              onClick={() => void onClearLogs(exportServiceParam)}
            >
              <Trash2 size={12} />
              {t.logsPage.clear}
            </button>
          </div>
        </div>

        <div className="console-body" ref={bodyRef} style={{ flex: 1, height: 'auto' }}>
          {filteredLogs.length === 0 ? (
            logs.length > 0 ? (
              <div className="empty-state compact" data-testid="logs-empty-filtered">
                <span>{t.logsPage.empty}</span>
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => {
                    setServiceFilter('all');
                    setLevelFilter('all');
                    setSearch('');
                  }}
                >
                  {t.logsPage.resetFilters}
                </button>
              </div>
            ) : (
              <div className="empty-state compact" data-testid="logs-empty">
                <span className="empty-state-title">{t.logsPage.emptyNoLogsTitle}</span>
                <span>{t.logsPage.emptyNoLogs}</span>
              </div>
            )
          ) : (
            <>
              {hiddenLogCount > 0 && (
                <div style={{ display: 'flex', justifyContent: 'center', paddingBottom: 8 }}>
                  <button
                    type="button"
                    className="btn btn-sm"
                    data-testid="logs-load-older"
                    onClick={() => {
                      setAutoScroll(false);
                      setVisibleCount((c) => c + LOG_WINDOW_STEP);
                    }}
                  >
                    {t.logsPage.loadOlder.replace('{count}', String(hiddenLogCount))}
                  </button>
                </div>
              )}
              {visibleLogs.map((entry) => (
                <LogRow key={entry.id} entry={entry} locale={t.locale} />
              ))}
            </>
          )}
        </div>
      </div>
    </div>
  );
};
