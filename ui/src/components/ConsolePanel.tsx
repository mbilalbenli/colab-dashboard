import React, { useEffect, useRef, useState } from 'react';
import { ChevronDown, ChevronUp, Terminal, Trash2 } from 'lucide-react';
import type { LogEntry, ServiceId } from '../types/api';
import type { Translations } from '../i18n/translations';

export type LogFilter = 'all' | ServiceId;

interface ConsolePanelProps {
  logs: LogEntry[];
  filter: LogFilter;
  onFilterChange: (f: LogFilter) => void;
  onClear: () => void;
  t: Translations;
}

function formatLogTime(ts: string): string {
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return ts;
  return d.toLocaleTimeString();
}

export const ConsolePanel: React.FC<ConsolePanelProps> = ({
  logs,
  filter,
  onFilterChange,
  onClear,
  t,
}) => {
  const [collapsed, setCollapsed] = useState(false);
  const [autoScroll, setAutoScroll] = useState(true);
  const bodyRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (autoScroll && !collapsed && bodyRef.current) {
      bodyRef.current.scrollTop = bodyRef.current.scrollHeight;
    }
  }, [logs, autoScroll, collapsed]);

  return (
    <section className="console-card" aria-label={t.dashboard.logsTitle}>
      <div className="console-header">
        <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
          <Terminal size={15} color="#818cf8" />
          <strong style={{ fontSize: 13 }}>{t.dashboard.logsTitle}</strong>
          <span
            style={{
              fontSize: 11,
              color: 'var(--text-muted)',
              background: 'var(--bg-input)',
              padding: '1px 7px',
              borderRadius: 99,
            }}
          >
            {logs.length}
          </span>
        </div>

        <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
          <div className="tabs">
            {(
              [
                { id: 'all', label: t.dashboard.logsAll },
                { id: 'qwen_vl', label: 'Qwen 2.5' },
                { id: 'flux', label: 'FLUX' },
                { id: 'tts_tr', label: 'TTS TR' },
              ] as const
            ).map((tab) => (
              <button
                key={tab.id}
                type="button"
                className={`tab-btn ${filter === tab.id ? 'active' : ''}`}
                aria-pressed={filter === tab.id}
                onClick={() => onFilterChange(tab.id)}
              >
                {tab.label}
              </button>
            ))}
          </div>

          <label
            style={{
              display: 'inline-flex',
              alignItems: 'center',
              gap: 5,
              fontSize: 12,
              color: 'var(--text-secondary)',
              cursor: 'pointer',
            }}
          >
            <input
              type="checkbox"
              checked={autoScroll}
              onChange={(e) => setAutoScroll(e.target.checked)}
            />
            {t.dashboard.logsAutoScroll}
          </label>

          <button className="btn btn-sm" onClick={onClear}>
            <Trash2 size={12} />
            {t.dashboard.logsClear}
          </button>

          <button
            type="button"
            className="btn btn-sm btn-ghost"
            onClick={() => setCollapsed((c) => !c)}
            aria-expanded={!collapsed}
            aria-label={collapsed ? t.dashboard.logsExpand : t.dashboard.logsCollapse}
            title={collapsed ? t.dashboard.logsExpand : t.dashboard.logsCollapse}
          >
            {collapsed ? <ChevronUp size={15} /> : <ChevronDown size={15} />}
          </button>
        </div>
      </div>

      {!collapsed && (
        <div className="console-body" ref={bodyRef}>
          {logs.length === 0 ? (
            <div style={{ color: 'var(--text-muted)', padding: '24px 0', textAlign: 'center' }}>
              {t.dashboard.logsEmpty}
            </div>
          ) : (
            logs.map((entry) => (
              <div key={entry.id} className={`log-line ${entry.level}`}>
                <span className="log-ts">{formatLogTime(entry.timestamp)}</span>
                <span className="log-src">[{entry.service ?? 'system'}]</span>
                <span className="log-msg">{entry.message}</span>
              </div>
            ))
          )}
        </div>
      )}
    </section>
  );
};
