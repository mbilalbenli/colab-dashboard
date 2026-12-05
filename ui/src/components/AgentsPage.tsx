import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Plus, Square, Trash2, Send, X } from 'lucide-react';
import {
  agentDeleteRun,
  agentGetRun,
  agentListProviders,
  agentListRuns,
  agentRemoveProvider,
  agentSaveProvider,
  agentSend,
  agentStartRun,
  agentStopRun,
  subscribeToAgentEvents,
  type AgentEvent,
  type AgentProvider,
  type AgentRun,
  type AgentRunStatus,
  type AgentRunSummary,
} from '../api/tauri';
import type { LanguageCode, ModelEntry } from '../types/api';

const STR = {
  tr: {
    title: "Agent'lar",
    newRun: 'Yeni görev',
    providers: 'Sağlayıcılar',
    noRuns: 'Henüz görev yok. Bir agent seçip ilk görevi başlat.',
    pickRun: 'Soldan bir görev seç ya da yeni bir görev başlat.',
    provider: 'Agent',
    folder: 'Proje klasörü',
    folderHint: 'Claude Code ve Codex bu klasörde çalışır. Örnek: ~/Projects/app',
    model: 'Model',
    modelHint: 'Boş bırakılırsa varsayılan model',
    permission: 'İzin',
    prompt: 'Görev',
    promptPh: 'Agent ne yapsın?',
    start: 'Başlat',
    send: 'Gönder',
    stop: 'Durdur',
    delete: 'Sil',
    followPh: 'Devam mesajı yaz… (Ctrl+Enter)',
    status: { running: 'Çalışıyor', idle: 'Bekliyor', done: 'Bitti', error: 'Hata', stopped: 'Durduruldu' },
    unavailable: 'kurulu değil',
    addProvider: 'OpenAI uyumlu API ekle',
    name: 'Ad',
    baseUrl: 'Base URL',
    apiKey: 'API anahtarı',
    apiKeyKeep: 'Boş bırakılırsa kayıtlı anahtar korunur',
    defaultModel: 'Varsayılan model',
    save: 'Kaydet',
    remove: 'Kaldır',
    edit: 'Düzenle',
    presets: 'Hazır ayarlar',
    keySaved: 'anahtar kayıtlı',
    noKey: 'anahtar yok',
    builtIn: 'yerleşik',
    you: 'Sen',
    desktopOnly: "Agent'lar sadece masaüstü uygulamasında çalışır.",
    perms: {
      default: 'Sor (varsayılan)',
      acceptEdits: 'Düzenlemeleri kabul et',
      plan: 'Sadece plan',
      'read-only': 'Salt okunur',
      'workspace-write': 'Klasöre yazabilir',
    },
  },
  en: {
    title: 'Agents',
    newRun: 'New task',
    providers: 'Providers',
    noRuns: 'No tasks yet. Pick an agent and start the first one.',
    pickRun: 'Pick a task on the left or start a new one.',
    provider: 'Agent',
    folder: 'Project folder',
    folderHint: 'Claude Code and Codex run in this folder. Example: ~/Projects/app',
    model: 'Model',
    modelHint: 'Leave empty for the default model',
    permission: 'Permission',
    prompt: 'Task',
    promptPh: 'What should the agent do?',
    start: 'Start',
    send: 'Send',
    stop: 'Stop',
    delete: 'Delete',
    followPh: 'Write a follow-up… (Ctrl+Enter)',
    status: { running: 'Working', idle: 'Waiting', done: 'Done', error: 'Error', stopped: 'Stopped' },
    unavailable: 'not installed',
    addProvider: 'Add OpenAI-compatible API',
    name: 'Name',
    baseUrl: 'Base URL',
    apiKey: 'API key',
    apiKeyKeep: 'Leave empty to keep the saved key',
    defaultModel: 'Default model',
    save: 'Save',
    remove: 'Remove',
    edit: 'Edit',
    presets: 'Presets',
    keySaved: 'key saved',
    noKey: 'no key',
    builtIn: 'built in',
    you: 'You',
    desktopOnly: 'Agents only run in the desktop app.',
    perms: {
      default: 'Ask (default)',
      acceptEdits: 'Accept edits',
      plan: 'Plan only',
      'read-only': 'Read only',
      'workspace-write': 'Can write to folder',
    },
  },
} as const;

const PRESETS = [
  { name: 'OpenRouter', base_url: 'https://openrouter.ai/api/v1', default_model: 'anthropic/claude-sonnet-4.5' },
  { name: 'Ollama', base_url: 'http://127.0.0.1:11434/v1', default_model: 'qwen3:8b' },
  { name: 'Gemini', base_url: 'https://generativelanguage.googleapis.com/v1beta/openai', default_model: 'gemini-2.5-flash' },
  { name: 'OpenAI', base_url: 'https://api.openai.com/v1', default_model: 'gpt-5' },
];

const FOLDER_KEY = 'agent-hub:last-folder';

function permissionOptions(kind: AgentProvider['kind'] | undefined): string[] {
  if (kind === 'claude_code') return ['default', 'acceptEdits', 'plan'];
  if (kind === 'codex') return ['read-only', 'workspace-write'];
  return [];
}

function relTime(iso: string, lang: LanguageCode): string {
  const diff = (Date.now() - Date.parse(iso)) / 1000;
  const rtf = new Intl.RelativeTimeFormat(lang, { numeric: 'auto' });
  if (diff < 60) return rtf.format(-Math.round(diff), 'second');
  if (diff < 3600) return rtf.format(-Math.round(diff / 60), 'minute');
  if (diff < 86400) return rtf.format(-Math.round(diff / 3600), 'hour');
  return rtf.format(-Math.round(diff / 86400), 'day');
}

interface Props {
  language: LanguageCode;
  catalog: ModelEntry[];
  isDesktop: boolean;
  onToast: (msg: string) => void;
}

export const AgentsPage: React.FC<Props> = ({ language, catalog, isDesktop, onToast }) => {
  const s = STR[language] ?? STR.en;
  const [providers, setProviders] = useState<AgentProvider[]>([]);
  const [runs, setRuns] = useState<AgentRunSummary[]>([]);
  const [selected, setSelected] = useState<string | null>(null);
  const [detail, setDetail] = useState<AgentRun | null>(null);
  const [mode, setMode] = useState<'run' | 'new' | 'providers'>('new');
  const selectedRef = useRef<string | null>(null);
  selectedRef.current = selected;

  const refreshProviders = useCallback(async () => {
    try {
      setProviders(await agentListProviders());
    } catch (e) {
      onToast(String(e));
    }
  }, [onToast]);

  const refreshRuns = useCallback(async () => {
    try {
      setRuns(await agentListRuns());
    } catch (e) {
      onToast(String(e));
    }
  }, [onToast]);

  useEffect(() => {
    void refreshProviders();
    void refreshRuns();
  }, [refreshProviders, refreshRuns]);

  useEffect(() => {
    let off: (() => void) | undefined;
    void subscribeToAgentEvents({
      onEvent: (ev: AgentEvent) => {
        if (ev.run_id !== selectedRef.current) return;
        setDetail((d) => (d && d.id === ev.run_id && !d.events.some((x) => x.seq === ev.seq)
          ? { ...d, events: [...d.events, ev] }
          : d));
      },
      onRunUpdated: (sum) => {
        setRuns((list) => {
          const rest = list.filter((r) => r.id !== sum.id);
          return [sum, ...rest];
        });
        setDetail((d) => (d && d.id === sum.id ? { ...d, status: sum.status, cost_usd: sum.cost_usd } : d));
      },
    }).then((f) => {
      off = f;
    });
    return () => off?.();
  }, []);

  const openRun = useCallback(
    async (id: string) => {
      setSelected(id);
      setMode('run');
      try {
        setDetail(await agentGetRun(id));
      } catch (e) {
        onToast(String(e));
      }
    },
    [onToast]
  );

  const working = runs.filter((r) => r.status === 'running').length;

  return (
    <div className="agents-page">
      <aside className="agents-rail" aria-label={s.title}>
        <div className="agents-rail-head">
          <h2>{s.title}</h2>
          {working > 0 && <span className="agents-working">{working} {s.status.running.toLowerCase()}</span>}
        </div>
        <div className="agents-rail-actions">
          <button type="button" className={`btn btn-sm ${mode === 'new' ? 'btn-primary' : ''}`} onClick={() => { setMode('new'); setSelected(null); }}>
            <Plus size={14} />
            {s.newRun}
          </button>
          <button type="button" className={`btn btn-sm ${mode === 'providers' ? 'is-current' : ''}`} onClick={() => { setMode('providers'); setSelected(null); }}>
            {s.providers}
          </button>
        </div>
        {runs.length === 0 ? (
          <p className="agents-empty">{s.noRuns}</p>
        ) : (
          <ul className="agents-run-list">
            {runs.map((r) => (
              <li key={r.id}>
                <button
                  type="button"
                  className={`agents-run-row ${selected === r.id ? 'is-selected' : ''}`}
                  onClick={() => void openRun(r.id)}
                >
                  <span className="agents-run-title">{r.title}</span>
                  <span className="agents-run-meta">
                    <span>{r.provider_name}</span>
                    <StatusWord status={r.status} label={s.status[r.status]} />
                    <span className="agents-run-time">{relTime(r.updated_at, language)}</span>
                  </span>
                </button>
              </li>
            ))}
          </ul>
        )}
      </aside>

      <section className="agents-main">
        {!isDesktop && <p className="agents-notice">{s.desktopOnly}</p>}
        {mode === 'new' && (
          <NewRunForm
            s={s}
            providers={providers}
            catalog={catalog}
            onStarted={async (sum) => {
              await refreshRuns();
              void openRun(sum.id);
            }}
            onToast={onToast}
          />
        )}
        {mode === 'providers' && (
          <ProvidersPanel s={s} providers={providers} onChanged={refreshProviders} onToast={onToast} />
        )}
        {mode === 'run' && detail && (
          <RunView
            s={s}
            run={detail}
            onDelete={async () => {
              await agentDeleteRun(detail.id);
              setDetail(null);
              setSelected(null);
              setMode('new');
              void refreshRuns();
            }}
            onToast={onToast}
          />
        )}
        {mode === 'run' && !detail && <p className="agents-empty">{s.pickRun}</p>}
      </section>
    </div>
  );
};

type S = (typeof STR)['tr'] | (typeof STR)['en'];

const StatusWord: React.FC<{ status: AgentRunStatus; label: string }> = ({ status, label }) => (
  <span className={`agents-status is-${status}`}>{label}</span>
);

const NewRunForm: React.FC<{
  s: S;
  providers: AgentProvider[];
  catalog: ModelEntry[];
  onStarted: (sum: AgentRunSummary) => void | Promise<void>;
  onToast: (msg: string) => void;
}> = ({ s, providers, catalog, onStarted, onToast }) => {
  const [providerId, setProviderId] = useState('claude_code');
  const [folder, setFolder] = useState(() => localStorage.getItem(FOLDER_KEY) ?? '');
  const [model, setModel] = useState('');
  const [permission, setPermission] = useState('');
  const [prompt, setPrompt] = useState('');
  const [busy, setBusy] = useState(false);

  const provider = providers.find((p) => p.id === providerId);
  const perms = permissionOptions(provider?.kind);
  const needsFolder = provider?.kind === 'claude_code' || provider?.kind === 'codex';
  const chatModels = useMemo(() => catalog.filter((m) => m.service === 'qwen_vl'), [catalog]);

  useEffect(() => {
    setPermission(perms[0] ?? '');
    setModel('');
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [providerId]);

  const submit = async () => {
    if (!prompt.trim() || busy) return;
    setBusy(true);
    try {
      if (needsFolder) localStorage.setItem(FOLDER_KEY, folder);
      const sum = await agentStartRun({
        provider_id: providerId,
        prompt,
        cwd: needsFolder ? folder : null,
        model: model || null,
        permission_mode: permission || null,
      });
      setPrompt('');
      await onStarted(sum);
    } catch (e) {
      onToast(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <form
      className="agents-form"
      onSubmit={(e) => {
        e.preventDefault();
        void submit();
      }}
    >
      <h3>{s.newRun}</h3>
      <fieldset className="agents-provider-pick">
        <legend>{s.provider}</legend>
        {providers.map((p) => (
          <label key={p.id} className={`agents-provider-option ${!p.available ? 'is-off' : ''}`}>
            <input
              type="radio"
              name="provider"
              value={p.id}
              checked={providerId === p.id}
              disabled={!p.available}
              onChange={() => setProviderId(p.id)}
            />
            <span className="agents-provider-name">{p.name}</span>
            <span className="agents-provider-detail">{p.available ? p.detail : s.unavailable}</span>
          </label>
        ))}
      </fieldset>

      <div className="agents-form-grid">
        {needsFolder && (
          <div className="field">
            <label htmlFor="agent-folder">{s.folder}</label>
            <input id="agent-folder" className="input mono" value={folder} onChange={(e) => setFolder(e.target.value)} placeholder="~/Projects/app" required />
            <small>{s.folderHint}</small>
          </div>
        )}
        <div className="field">
          <label htmlFor="agent-model">{s.model}</label>
          <input
            id="agent-model"
            className="input mono"
            list={provider?.kind === 'colab' ? 'agent-colab-models' : undefined}
            value={model}
            onChange={(e) => setModel(e.target.value)}
            placeholder={provider?.default_model || s.modelHint}
          />
          <datalist id="agent-colab-models">
            {chatModels.map((m) => (
              <option key={m.id} value={m.id}>{m.name}</option>
            ))}
          </datalist>
        </div>
        {perms.length > 0 && (
          <div className="field">
            <label htmlFor="agent-perm">{s.permission}</label>
            <select id="agent-perm" className="input" value={permission} onChange={(e) => setPermission(e.target.value)}>
              {perms.map((p) => (
                <option key={p} value={p}>{s.perms[p as keyof S['perms']]}</option>
              ))}
            </select>
          </div>
        )}
      </div>

      <div className="field">
        <label htmlFor="agent-prompt">{s.prompt}</label>
        <textarea
          id="agent-prompt"
          className="input agents-prompt"
          rows={6}
          value={prompt}
          onChange={(e) => setPrompt(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
              e.preventDefault();
              void submit();
            }
          }}
          placeholder={s.promptPh}
        />
      </div>
      <div className="agents-form-foot">
        <kbd>Ctrl Enter</kbd>
        <button type="submit" className="btn btn-primary" disabled={busy || !prompt.trim() || !provider?.available}>
          <Send size={14} />
          {s.start}
        </button>
      </div>
    </form>
  );
};

const RunView: React.FC<{
  s: S;
  run: AgentRun;
  onDelete: () => void | Promise<void>;
  onToast: (msg: string) => void;
}> = ({ s, run, onDelete, onToast }) => {
  const [draft, setDraft] = useState('');
  const endRef = useRef<HTMLDivElement>(null);
  const running = run.status === 'running';

  useEffect(() => {
    endRef.current?.scrollIntoView({ block: 'end' });
  }, [run.events.length]);

  const send = async () => {
    if (!draft.trim() || running) return;
    try {
      await agentSend(run.id, draft);
      setDraft('');
    } catch (e) {
      onToast(String(e));
    }
  };

  return (
    <div className="agents-run">
      <header className="agents-run-head">
        <div>
          <h3>{run.title}</h3>
          <p className="agents-run-sub">
            <span>{run.provider_name}</span>
            {run.model && <code>{run.model}</code>}
            {run.cwd && <code>{run.cwd}</code>}
            {run.cost_usd != null && <span className="num">${run.cost_usd.toFixed(4)}</span>}
            <StatusWord status={run.status} label={s.status[run.status]} />
          </p>
        </div>
        <div className="agents-run-tools">
          {running && (
            <button type="button" className="btn btn-sm" onClick={() => void agentStopRun(run.id).catch((e) => onToast(String(e)))}>
              <Square size={13} />
              {s.stop}
            </button>
          )}
          <button type="button" className="btn btn-sm btn-ghost" onClick={() => void onDelete()} aria-label={s.delete} title={s.delete}>
            <Trash2 size={14} />
          </button>
        </div>
      </header>

      <div className="agents-log" role="log" aria-live="polite">
        {run.events.map((ev) => (
          <EventLine key={ev.seq} ev={ev} you={s.you} />
        ))}
        <div ref={endRef} />
      </div>

      <form
        className="agents-composer"
        onSubmit={(e) => {
          e.preventDefault();
          void send();
        }}
      >
        <textarea
          className="input"
          rows={2}
          value={draft}
          disabled={running}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
              e.preventDefault();
              void send();
            }
          }}
          placeholder={s.followPh}
          aria-label={s.followPh}
        />
        <button type="submit" className="btn btn-primary" disabled={running || !draft.trim()}>
          <Send size={14} />
          {s.send}
        </button>
      </form>
    </div>
  );
};

const EventLine: React.FC<{ ev: AgentEvent; you: string }> = ({ ev, you }) => {
  switch (ev.kind) {
    case 'user':
      return (
        <div className="ev ev-user">
          <span className="ev-who">{you}</span>
          <p>{ev.text}</p>
        </div>
      );
    case 'text':
      return <p className="ev ev-text">{ev.text}</p>;
    case 'tool':
      return <code className="ev ev-tool">{ev.text}</code>;
    case 'tool_result':
      return (
        <details className="ev ev-result">
          <summary>{ev.text.split('\n')[0].slice(0, 120) || '…'}</summary>
          <pre>{ev.text}</pre>
        </details>
      );
    case 'error':
      return <p className="ev ev-error" role="alert">{ev.text}</p>;
    default:
      return <p className="ev ev-status">{ev.text}</p>;
  }
};

const ProvidersPanel: React.FC<{
  s: S;
  providers: AgentProvider[];
  onChanged: () => void | Promise<void>;
  onToast: (msg: string) => void;
}> = ({ s, providers, onChanged, onToast }) => {
  const [form, setForm] = useState({ id: '', name: '', base_url: '', api_key: '', default_model: '' });
  const [busy, setBusy] = useState(false);

  const save = async () => {
    setBusy(true);
    try {
      await agentSaveProvider(form);
      setForm({ id: '', name: '', base_url: '', api_key: '', default_model: '' });
      await onChanged();
    } catch (e) {
      onToast(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="agents-providers">
      <h3>{s.providers}</h3>
      <table className="agents-table">
        <tbody>
          {providers.map((p) => (
            <tr key={p.id}>
              <th scope="row">{p.name}</th>
              <td className={p.available ? '' : 'is-off'}>{p.available ? p.detail : s.unavailable}</td>
              <td className="mono">{p.default_model}</td>
              <td>{p.kind === 'openai_compatible' || p.kind === 'colab' ? (p.has_api_key ? s.keySaved : s.noKey) : s.builtIn}</td>
              <td className="agents-table-actions">
                {p.removable && (
                  <>
                    <button
                      type="button"
                      className="btn btn-sm btn-ghost"
                      onClick={() => setForm({ id: p.id, name: p.name, base_url: p.base_url ?? '', api_key: '', default_model: p.default_model })}
                    >
                      {s.edit}
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm btn-ghost"
                      aria-label={`${s.remove} ${p.name}`}
                      onClick={() => void agentRemoveProvider(p.id).then(onChanged).catch((e) => onToast(String(e)))}
                    >
                      <X size={14} />
                    </button>
                  </>
                )}
              </td>
            </tr>
          ))}
        </tbody>
      </table>

      <form
        className="agents-form"
        onSubmit={(e) => {
          e.preventDefault();
          void save();
        }}
      >
        <h4>{s.addProvider}</h4>
        <div className="agents-presets">
          <span>{s.presets}</span>
          {PRESETS.map((p) => (
            <button key={p.name} type="button" className="btn btn-sm" onClick={() => setForm((f) => ({ ...f, ...p }))}>
              {p.name}
            </button>
          ))}
        </div>
        <div className="agents-form-grid">
          <div className="field">
            <label htmlFor="prov-name">{s.name}</label>
            <input id="prov-name" className="input" value={form.name} onChange={(e) => setForm({ ...form, name: e.target.value })} required />
          </div>
          <div className="field">
            <label htmlFor="prov-url">{s.baseUrl}</label>
            <input id="prov-url" className="input mono" value={form.base_url} onChange={(e) => setForm({ ...form, base_url: e.target.value })} placeholder="https://…/v1" required />
          </div>
          <div className="field">
            <label htmlFor="prov-key">{s.apiKey}</label>
            <input id="prov-key" className="input mono" type="password" autoComplete="off" value={form.api_key} onChange={(e) => setForm({ ...form, api_key: e.target.value })} />
            {form.id && <small>{s.apiKeyKeep}</small>}
          </div>
          <div className="field">
            <label htmlFor="prov-model">{s.defaultModel}</label>
            <input id="prov-model" className="input mono" value={form.default_model} onChange={(e) => setForm({ ...form, default_model: e.target.value })} />
          </div>
        </div>
        <div className="agents-form-foot">
          <button type="submit" className="btn btn-primary" disabled={busy}>
            {s.save}
          </button>
        </div>
      </form>
    </div>
  );
};
