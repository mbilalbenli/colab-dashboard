import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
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
import { exportDiagnostics, saveDiagnosticsFile } from '../api/tauri';
import { DarkSelect, type DarkSelectOption } from './DarkSelect';

interface LogsPageProps {
  logs: LogEntry[];
  t: Translations;
  onClearLogs: (service?: ServiceId | null) => Promise<void>;
}

function formatLogTime(ts: string): string {
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return ts;
  return d.toLocaleTimeString();
}

export const LogsPage: React.FC<LogsPageProps> = ({ logs, t, onClearLogs }) => {
  const [serviceFilter, setServiceFilter] = useState<'all' | ServiceId | 'system'>('all');
  const [levelFilter, setLevelFilter] = useState<'all' | LogLevel>('all');
  const [search, setSearch] = useState('');
  const [autoScroll, setAutoScroll] = useState(true);

  const [exportFormat, setExportFormat] = useState<DiagnosticFormat>('markdown');
  const [exporting, setExporting] = useState(false);
  const [exportFeedback, setExportFeedback] = useState<string | null>(null);
  const [lastRedacted, setLastRedacted] = useState<number | null>(null);

  const bodyRef = useRef<HTMLDivElement | null>(null);

  const serviceOptions: DarkSelectOption[] = [
    { value: 'all', label: t.logsPage.allServices },
    { value: 'qwen_vl', label: 'Qwen 2.5' },
    { value: 'flux', label: 'FLUX' },
    { value: 'tts_tr', label: 'TTS TR' },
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
    if (autoScroll && bodyRef.current) {
      bodyRef.current.scrollTop = bodyRef.current.scrollHeight;
    }
  }, [filteredLogs, autoScroll]);

  const exportServiceParam: ServiceId | null =
    serviceFilter === 'qwen_vl' || serviceFilter === 'flux' || serviceFilter === 'tts_tr'
      ? serviceFilter
      : null;

  const handleCopyExport = async () => {
    setExporting(true);
    setExportFeedback(null);
    try {
      const res = await exportDiagnostics(exportFormat, exportServiceParam);
      await navigator.clipboard.writeText(res.content);
      setLastRedacted(res.redacted_count);
      setExportFeedback(t.logsPage.copiedClipboard);
    } catch (e) {
      setExportFeedback(String(e));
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
      setExportFeedback(`${t.logsPage.savedTo} ${res.path}`);
    } catch (e) {
      setExportFeedback(String(e));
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
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6, color: 'var(--success-text)' }}>
              <Check size={13} />
              <span style={{ fontFamily: 'var(--font-mono)', fontSize: 11.5 }}>{exportFeedback}</span>
            </span>
            {lastRedacted !== null && (
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5, color: '#94a3b8' }}>
                <ShieldCheck size={13} color="var(--success-text)" />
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
            <div style={{ width: 155 }}>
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
            <div style={{ color: 'var(--text-muted)', padding: '32px 0', textAlign: 'center' }}>
              {t.logsPage.empty}
            </div>
          ) : (
            filteredLogs.map((entry) => (
              <div key={entry.id} className={`log-line ${entry.level}`}>
                <span className="log-ts">{formatLogTime(entry.timestamp)}</span>
                <span className="log-src">[{entry.service ?? 'system'}]</span>
                <span className="log-msg">{entry.message}</span>
              </div>
            ))
          )}
        </div>
      </div>
    </div>
  );
};
