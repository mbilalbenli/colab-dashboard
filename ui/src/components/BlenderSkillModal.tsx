import React, { useCallback, useEffect, useState } from 'react';
import { AlertTriangle, Check, Loader2, X } from 'lucide-react';
import { getBlenderSkillTargets, installBlenderSkill } from '../api/blender';
import { formatUserError } from '../i18n/errorMessages';
import type { Translations } from '../i18n/translations';
import type { SkillTargetId, SkillTargetState, SkillTargetStatus } from '../types/api';

interface BlenderSkillModalProps {
  t: Translations;
  onClose: () => void;
}

/** States in which the install button is disabled: the app must not write there. */
const BLOCKED_STATES: SkillTargetState[] = [
  'managed_externally',
  'tool_not_installed',
  'newer_installed',
];

function badgeClass(state: SkillTargetState): string {
  switch (state) {
    case 'up_to_date':
      return 'meta-tag ok';
    case 'update_available':
    case 'locally_modified':
    case 'managed_externally':
    case 'newer_installed':
      return 'meta-tag warn';
    default:
      return 'meta-tag';
  }
}

function actionLabel(state: SkillTargetState, tb: Translations['blender']['skill']): string {
  switch (state) {
    case 'update_available':
      return tb.update;
    case 'up_to_date':
      return tb.reinstall;
    case 'locally_modified':
      return tb.overwrite;
    default:
      return tb.install;
  }
}

export const BlenderSkillModal: React.FC<BlenderSkillModalProps> = ({ t, onClose }) => {
  const tb = t.blender.skill;
  const [targets, setTargets] = useState<SkillTargetStatus[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<SkillTargetId | null>(null);
  const [confirmId, setConfirmId] = useState<SkillTargetId | null>(null);
  const [customPath, setCustomPath] = useState('');
  const [notice, setNotice] = useState<{ kind: 'ok' | 'error'; text: string } | null>(null);

  const load = useCallback(async () => {
    setLoadError(null);
    try {
      const list = await getBlenderSkillTargets();
      setTargets(list);
    } catch (err) {
      setTargets([]);
      setLoadError(`${tb.loadFailed} ${formatUserError(err, t)}`);
    }
  }, [t, tb.loadFailed]);

  useEffect(() => {
    void load();
  }, [load]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);

  const rows: SkillTargetStatus[] = targets
    ? targets.some((x) => x.id === 'custom')
      ? targets
      : [
          ...targets,
          { id: 'custom', path: '', state: 'not_installed', installed_version: null },
        ]
    : [];

  const runInstall = async (row: SkillTargetStatus, overwrite: boolean) => {
    setBusyId(row.id);
    setNotice(null);
    setConfirmId(null);
    try {
      const res = await installBlenderSkill(
        row.id,
        row.id === 'custom' ? customPath.trim() : null,
        overwrite
      );
      const parts = [tb.installedOk.replace('{path}', res.path)];
      if (res.backup_path) parts.push(tb.backupAt.replace('{path}', res.backup_path));
      setNotice({ kind: 'ok', text: parts.join(' ') });
      await load();
    } catch (err) {
      setNotice({ kind: 'error', text: formatUserError(err, t) });
    } finally {
      setBusyId(null);
    }
  };

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label={tb.title}
      data-testid="blender-skill-modal"
    >
      <div className="modal-card blender-skill-modal">
        <div className="modal-header">
          <h3 style={{ margin: 0, fontSize: 15 }}>{tb.title}</h3>
          <button type="button" className="btn btn-sm" onClick={onClose} aria-label={tb.close}>
            <X size={14} />
          </button>
        </div>
        <div className="modal-body">
          <p style={{ margin: 0, fontSize: 12.5, color: 'var(--text-secondary)' }}>{tb.intro}</p>

          {targets === null && (
            <div style={{ display: 'flex', alignItems: 'center', gap: 8, fontSize: 12.5 }}>
              <Loader2 size={13} className="spin" /> {tb.loading}
            </div>
          )}
          {loadError && (
            <div className="service-error-box" role="alert" data-testid="blender-skill-load-error">
              {loadError}
            </div>
          )}

          {rows.map((row) => {
            const blocked = BLOCKED_STATES.includes(row.state);
            const isBusy = busyId === row.id;
            const needsPath = row.id === 'custom' && customPath.trim() === '';
            return (
              <div
                key={row.id}
                className="blender-skill-row"
                data-testid={`blender-skill-target-${row.id}`}
              >
                <div className="blender-skill-row-top">
                  <strong>{tb.targets[row.id]}</strong>
                  <span
                    className={badgeClass(row.state)}
                    data-testid={`blender-skill-state-${row.id}`}
                  >
                    {tb.states[row.state]}
                  </span>
                </div>
                {row.id === 'custom' ? (
                  <input
                    type="text"
                    className="input"
                    value={customPath}
                    onChange={(e) => setCustomPath(e.target.value)}
                    placeholder="/path/to/skills/colab-blender"
                    aria-label={tb.targets.custom}
                    data-testid="blender-skill-custom-path"
                  />
                ) : (
                  <div className="blender-skill-path" title={row.path}>
                    {row.path}
                  </div>
                )}
                {(row.installed_version || row.bundled_version) && (
                  <div className="blender-skill-versions">
                    {row.installed_version && (
                      <span>
                        {tb.installedVersion}: {row.installed_version}
                      </span>
                    )}
                    {row.bundled_version && (
                      <span>
                        {tb.bundledVersion}: {row.bundled_version}
                      </span>
                    )}
                  </div>
                )}
                {row.legacy_duplicate && (
                  <div className="blender-skill-versions" style={{ color: '#fbbf24' }}>
                    {tb.legacyDuplicate}
                  </div>
                )}

                {confirmId === row.id ? (
                  <div className="blender-skill-confirm" data-testid={`blender-skill-confirm-${row.id}`}>
                    <p style={{ margin: 0, display: 'flex', gap: 6, alignItems: 'flex-start' }}>
                      <AlertTriangle size={14} style={{ flexShrink: 0, marginTop: 1 }} />
                      <span>{tb.overwriteConfirm}</span>
                    </p>
                    <div style={{ display: 'flex', gap: 8 }}>
                      <button type="button" className="btn btn-sm" onClick={() => setConfirmId(null)}>
                        {tb.cancel}
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm btn-danger"
                        onClick={() => void runInstall(row, true)}
                        data-testid={`blender-skill-confirm-yes-${row.id}`}
                      >
                        {tb.overwrite}
                      </button>
                    </div>
                  </div>
                ) : (
                  <div>
                    <button
                      type="button"
                      className="btn btn-sm btn-primary"
                      disabled={blocked || isBusy || busyId !== null || needsPath}
                      data-testid={`blender-skill-install-${row.id}`}
                      onClick={() => {
                        if (row.state === 'locally_modified') setConfirmId(row.id);
                        else void runInstall(row, false);
                      }}
                    >
                      {isBusy ? <Loader2 size={12} className="spin" /> : <Check size={12} />}
                      {isBusy ? tb.installing : actionLabel(row.state, tb)}
                    </button>
                  </div>
                )}
              </div>
            );
          })}

          {notice && (
            <div
              className={notice.kind === 'error' ? 'service-error-box' : 'blender-skill-ok'}
              role={notice.kind === 'error' ? 'alert' : 'status'}
              data-testid="blender-skill-notice"
            >
              {notice.text}
            </div>
          )}
        </div>
        <div className="modal-footer">
          <button type="button" className="btn btn-sm" onClick={() => void load()}>
            {tb.refresh}
          </button>
          <button type="button" className="btn btn-sm" onClick={onClose}>
            {tb.close}
          </button>
        </div>
      </div>
    </div>
  );
};
