import React, { useEffect, useState } from 'react';
import { BookOpen, Copy, Terminal } from 'lucide-react';
import { getCliShimStatus, installCliShim } from '../api/blender';
import { formatUserError } from '../i18n/errorMessages';
import type { Translations } from '../i18n/translations';
import { useCopyFeedback } from '../lib/useCopyFeedback';
import {
  BLENDER_EXPERIMENTAL,
  type BlenderRuntimeMeta,
  type CliShimStatus,
  type ServiceRuntimeState,
} from '../types/api';
import { BlenderSkillModal } from './BlenderSkillModal';

const FALLBACK_COMMAND = 'colab-dashboard blender';

type DaemonState = 'starting' | 'ready' | 'restarting' | 'degraded';

function isDaemonState(v: string | null | undefined): v is DaemonState {
  return v === 'starting' || v === 'ready' || v === 'restarting' || v === 'degraded';
}

/** Drive badge: mounted / not mounted / sync pending / unverified. */
export function driveBadge(
  meta: BlenderRuntimeMeta,
  tb: Translations['blender']
): { text: string; tone: 'ok' | 'warn' } | null {
  if (meta.drive_mounted === false) return { text: tb.drive.notMounted, tone: 'warn' };
  if (meta.drive_mounted == null && meta.drive_sync_state == null) return null;
  if (meta.drive_sync_pending === true || meta.drive_sync_state === 'pending') {
    return { text: tb.drive.syncPending, tone: 'warn' };
  }
  if (meta.drive_sync_state === 'unverified') return { text: tb.drive.unverified, tone: 'warn' };
  if (meta.drive_mounted === true) return { text: tb.drive.mounted, tone: 'ok' };
  return null;
}

/** Dirty badge; unknown (`null`/absent) is shown as unknown, never as clean. */
export function dirtyBadge(
  meta: BlenderRuntimeMeta,
  tb: Translations['blender']
): { text: string; tone: 'ok' | 'warn' | 'neutral' } {
  const dirty = meta.dirty_scene;
  if (dirty === true) return { text: tb.dirty.dirty, tone: 'warn' };
  if (dirty === false) return { text: tb.dirty.clean, tone: 'ok' };
  return { text: tb.dirty.unknown, tone: 'neutral' };
}

interface BlenderCardExtrasProps {
  t: Translations;
  runtime: ServiceRuntimeState;
}

/** Badges and actions that make the Blender card different from an inference card. */
export const BlenderCardExtras: React.FC<BlenderCardExtrasProps> = ({ t, runtime }) => {
  const tb = t.blender;
  const meta = runtime.blender_meta ?? null;
  const [skillOpen, setSkillOpen] = useState(false);
  const [shim, setShim] = useState<CliShimStatus | null>(null);
  const [shimBusy, setShimBusy] = useState(false);
  const [shimNote, setShimNote] = useState<{ kind: 'ok' | 'error'; text: string } | null>(null);
  const { copy, statusFor } = useCopyFeedback();

  useEffect(() => {
    let cancelled = false;
    getCliShimStatus()
      .then((s) => {
        if (!cancelled) setShim(s);
      })
      .catch(() => {
        // Backend without the shim commands: keep the install button, fall back to the binary.
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const command = (shim?.command?.trim() || FALLBACK_COMMAND) + ' status';
  const copyState = statusFor('cli');
  const shimOk = shim?.installed === true && shim.target_exists !== false;
  // An update (older stamp) is offered as such; any other reason to rewrite is a repair.
  const shimUpdate = shim?.installed === true && shim.update_available === true;
  const shimBroken = shim?.installed === true && !shimUpdate && (shim.needs_reinstall === true || !shimOk);
  const shimLabel = shimBusy
    ? tb.shimInstalling
    : shimUpdate
      ? tb.shimUpdate
      : shimBroken
        ? tb.shimRepair
        : shimOk
          ? tb.shimReinstall
          : tb.shimButton;
  // One standing hint about the shortcut's state (the result of a click is shown separately).
  const shimHint: string | null = !shim
    ? null
    : shim.conflict
      ? tb.shimConflictHint.replace('{path}', shim.path)
      : shimUpdate
        ? tb.shimOutdatedHint
            .replace('{installed}', shim.target_version?.trim() || '?')
            .replace('{app}', shim.app_version?.trim() || '?')
        : shimBroken
          ? tb.shimBrokenHint.replace('{path}', shim.path)
          : shim.installed && shim.on_path === false
            ? tb.shimInstalledNotOnPath.replace('{path}', shim.path)
            : !shim.installed && shim.system_provided
              ? tb.shimSystemHint
              : null;

  const onInstallShim = async () => {
    setShimBusy(true);
    setShimNote(null);
    try {
      const res = await installCliShim();
      setShim(res);
      setShimNote({
        kind: 'ok',
        text: res.on_path
          ? tb.shimInstalled.replace('{command}', res.command)
          : tb.shimInstalledNotOnPath.replace('{path}', res.path),
      });
    } catch (err) {
      setShimNote({ kind: 'error', text: `${tb.shimFailed} ${formatUserError(err, t)}` });
      // The failure may have changed nothing or revealed a conflict: show the current state.
      getCliShimStatus()
        .then(setShim)
        .catch(() => {});
    } finally {
      setShimBusy(false);
    }
  };

  const drive = meta ? driveBadge(meta, tb) : null;
  const dirty = meta ? dirtyBadge(meta, tb) : null;
  const daemon = meta && isDaemonState(meta.daemon_state) ? meta.daemon_state : null;

  return (
    <>
      {(BLENDER_EXPERIMENTAL || meta) && (
        <div className="blender-badges" data-testid="blender-badges">
          {BLENDER_EXPERIMENTAL && (
            <span className="meta-tag warn" title={tb.experimentalHint} data-testid="blender-badge-experimental">
              {tb.experimentalBadge}
            </span>
          )}
          {meta?.cycles_device && (
            <span className="meta-tag" data-testid="blender-badge-device" title={tb.deviceLabel}>
              {meta.cycles_device}
            </span>
          )}
          {meta?.blender_version && (
            <span className="meta-tag" data-testid="blender-badge-version" title={tb.versionLabel}>
              {tb.versionLabel} {meta.blender_version}
            </span>
          )}
          {drive && (
            <span className={`meta-tag ${drive.tone}`} data-testid="blender-badge-drive">
              {drive.text}
            </span>
          )}
          {dirty && (
            <span
              className={`meta-tag ${dirty.tone === 'neutral' ? '' : dirty.tone}`}
              data-testid="blender-badge-dirty"
            >
              {dirty.text}
            </span>
          )}
          {daemon && daemon !== 'ready' && (
            <span className="meta-tag warn" data-testid="blender-badge-daemon">
              {tb.daemon[daemon]}
            </span>
          )}
          {meta?.busy && (
            <span className="meta-tag" data-testid="blender-badge-busy">
              {tb.busy}
            </span>
          )}
          {meta?.restored_from && (
            <span className="meta-tag" data-testid="blender-badge-restored">
              {tb.restoredFrom}
            </span>
          )}
          {meta?.last_rescue?.path && (
            <span className="meta-tag ok" title={meta.last_rescue.path} data-testid="blender-badge-rescue">
              {tb.rescueAvailable}
            </span>
          )}
        </div>
      )}

      <div className="blender-actions" data-testid="blender-actions">
        <button
          type="button"
          className="btn btn-sm"
          onClick={() => void copy(command, 'cli')}
          data-testid="blender-copy-command"
          title={command}
        >
          <Copy size={13} />
          {copyState === 'copied'
            ? tb.copyCommandDone
            : copyState === 'failed'
              ? tb.copyCommandFailed
              : tb.copyCommand}
        </button>
        <button
          type="button"
          className="btn btn-sm"
          onClick={() => setSkillOpen(true)}
          data-testid="blender-open-skill"
        >
          <BookOpen size={13} />
          {tb.skillButton}
        </button>
        <button
          type="button"
          className={`btn btn-sm${shimUpdate || shimBroken ? ' btn-primary' : ''}`}
          disabled={shimBusy}
          onClick={() => void onInstallShim()}
          data-testid="blender-install-shim"
        >
          <Terminal size={13} />
          {shimLabel}
        </button>
      </div>
      {shimHint && !shimNote && (
        <div className="blender-hint blender-hint-warn" role="status" data-testid="blender-shim-hint">
          {shimHint}
        </div>
      )}
      {shimNote && (
        <div
          className={shimNote.kind === 'error' ? 'service-error-box' : 'blender-hint'}
          role={shimNote.kind === 'error' ? 'alert' : 'status'}
          data-testid="blender-shim-note"
        >
          {shimNote.text}
        </div>
      )}
      <div className="blender-hint">{tb.openHint}</div>

      {skillOpen && <BlenderSkillModal t={t} onClose={() => setSkillOpen(false)} />}
    </>
  );
};
