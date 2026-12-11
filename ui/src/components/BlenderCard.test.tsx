import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  getBlenderSkillTargets,
  resetMockBlenderState,
  setMockCliShim,
  setMockSkillTarget,
} from '../api/blender';
import { viewForInferenceService, viewForService } from '../app/serviceViews';
import { translations } from '../i18n/translations';
import type {
  BlenderRuntimeMeta,
  ModelEntry,
  ServiceConfig,
  ServiceRuntimeState,
} from '../types/api';
import { BlenderSkillModal } from './BlenderSkillModal';
import { ServiceCard } from './ServiceCard';

const t = translations.en;

const config: ServiceConfig = {
  selected_model_id: 'blender-5.2-lts',
  gpu: 'L4',
  high_mem: false,
  idle_timeout_minutes: 15,
  local_port: 18004,
  retry_gpus: ['T4'],
  mount_drive: null,
};

const models: ModelEntry[] = [
  {
    id: 'blender-5.2-lts',
    service: 'blender',
    name: 'Blender 5.2 LTS',
    hf_repo: 'blender/5.2.5',
    recommended_gpu: 'L4',
    vram_gb: 8,
    description_en: '',
    description_tr: '',
    supports_vision: false,
    supports_voice_clone: false,
    default_voice: null,
    requires_hf_token: false,
    custom_allowed: false,
    is_custom: false,
  },
];

function runtime(meta?: BlenderRuntimeMeta | null, status: ServiceRuntimeState['status'] = 'running'): ServiceRuntimeState {
  return {
    service: 'blender',
    status,
    session_name: 'colabdash-blender',
    active_model_id: 'blender-5.2-lts',
    local_port: 18004,
    started_at: '2026-12-11T10:00:00Z',
    last_activity_at: '2026-12-11T10:00:00Z',
    error_message: null,
    tunnel_connected: status === 'running',
    blender_meta: meta ?? null,
  };
}

function renderCard(rt: ServiceRuntimeState, onOpenPlayground = vi.fn()) {
  render(
    <ServiceCard
      serviceId="blender"
      config={config}
      runtime={rt}
      models={models}
      t={t}
      busy={false}
      useDriveCache={true}
      driveStatus="mounted"
      onConfigChange={vi.fn()}
      onStart={vi.fn()}
      onStop={vi.fn()}
      onOpenPlayground={onOpenPlayground}
    />
  );
  return onOpenPlayground;
}

function renderCardUnmountable(rt: ServiceRuntimeState) {
  return render(
    <ServiceCard
      serviceId="blender"
      config={config}
      runtime={rt}
      models={models}
      t={t}
      busy={false}
      useDriveCache={true}
      driveStatus="mounted"
      onConfigChange={vi.fn()}
      onStart={vi.fn()}
      onStop={vi.fn()}
      onOpenPlayground={vi.fn()}
    />
  );
}

beforeEach(() => {
  resetMockBlenderState();
  window.localStorage.clear();
});

describe('Blender service card', () => {
  it('renders device, version, Drive and dirty badges from blender_meta', () => {
    renderCard(
      runtime({
        blender_version: '5.2.5',
        cycles_device: 'OPTIX',
        drive_mounted: true,
        drive_sync_state: 'synced',
        drive_sync_pending: false,
        dirty_scene: true,
        daemon_state: 'ready',
      })
    );
    expect(screen.getByTestId('service-card-blender')).toBeInTheDocument();
    expect(screen.getByTestId('blender-badge-device')).toHaveTextContent('OPTIX');
    expect(screen.getByTestId('blender-badge-version')).toHaveTextContent('5.2.5');
    expect(screen.getByTestId('blender-badge-drive')).toHaveTextContent(t.blender.drive.mounted);
    expect(screen.getByTestId('blender-badge-dirty')).toHaveTextContent(t.blender.dirty.dirty);
    expect(screen.queryByTestId('blender-badge-daemon')).not.toBeInTheDocument();
  });

  it.each<[Partial<BlenderRuntimeMeta>, string]>([
    [{ drive_mounted: false }, t.blender.drive.notMounted],
    [{ drive_mounted: true, drive_sync_pending: true, drive_sync_state: 'pending' }, t.blender.drive.syncPending],
    [{ drive_mounted: true, drive_sync_state: 'unverified' }, t.blender.drive.unverified],
  ])('maps the Drive state %j to a badge', (partial, text) => {
    renderCard(runtime({ cycles_device: 'CUDA', ...partial }));
    expect(screen.getByTestId('blender-badge-drive')).toHaveTextContent(text);
  });

  it('shows an unknown dirty state as unknown, never as saved', () => {
    renderCard(runtime({ cycles_device: 'CPU', dirty_scene: null }));
    expect(screen.getByTestId('blender-badge-dirty')).toHaveTextContent(t.blender.dirty.unknown);
    expect(screen.getByTestId('blender-badge-dirty')).not.toHaveTextContent(t.blender.dirty.clean);
  });

  it('flags a degraded daemon', () => {
    renderCard(runtime({ cycles_device: 'CUDA', daemon_state: 'degraded' }));
    expect(screen.getByTestId('blender-badge-daemon')).toHaveTextContent(t.blender.daemon.degraded);
  });

  it('has no playground button and never triggers a playground navigation', async () => {
    const user = userEvent.setup();
    const onOpenPlayground = renderCard(runtime());
    expect(screen.queryByTitle(t.services.openPlayground)).not.toBeInTheDocument();
    await user.click(screen.getByTestId('service-card-blender'));
    expect(onOpenPlayground).not.toHaveBeenCalled();
  });

  it('does not show the dashboard Drive-cache chip (Blender reports its own Drive badge)', () => {
    renderCard(runtime(null, 'sleeping'));
    expect(screen.queryByTestId('service-drive-indicator')).not.toBeInTheDocument();
  });

  it('copies the CLI command', async () => {
    const user = userEvent.setup();
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    renderCard(runtime());
    await user.click(screen.getByTestId('blender-copy-command'));
    expect(writeText).toHaveBeenCalledWith('colab-dashboard blender status');
    expect(screen.getByTestId('blender-copy-command')).toHaveTextContent(t.blender.copyCommandDone);
  });

  it('installs the CLI shortcut and then uses its command', async () => {
    const user = userEvent.setup();
    renderCard(runtime());
    await user.click(screen.getByTestId('blender-install-shim'));
    expect(await screen.findByTestId('blender-shim-note')).toHaveTextContent('colab-blender');
    await waitFor(() =>
      expect(screen.getByTestId('blender-install-shim')).toHaveTextContent(t.blender.shimReinstall)
    );
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    await user.click(screen.getByTestId('blender-copy-command'));
    expect(writeText).toHaveBeenCalledWith('colab-blender status');
  });

  it('offers an update when the shortcut was written by an older app version', async () => {
    const user = userEvent.setup();
    setMockCliShim({
      installed: true,
      target_exists: true,
      command: 'colab-blender',
      target_version: '0.2.5',
      app_version: '0.3.0',
      needs_reinstall: true,
      update_available: true,
    });
    renderCard(runtime());
    const button = screen.getByTestId('blender-install-shim');
    await waitFor(() => expect(button).toHaveTextContent(t.blender.shimUpdate));
    const hint = screen.getByTestId('blender-shim-hint');
    expect(hint).toHaveTextContent('0.2.5');
    expect(hint).toHaveTextContent('0.3.0');
    await user.click(button);
    expect(await screen.findByTestId('blender-shim-note')).toHaveTextContent('colab-blender');
    await waitFor(() => expect(button).toHaveTextContent(t.blender.shimReinstall));
    expect(screen.queryByTestId('blender-shim-hint')).not.toBeInTheDocument();
  });

  it('offers a repair (not an update) when the shortcut points somewhere else', async () => {
    setMockCliShim({
      installed: true,
      target_exists: false,
      target_version: '0.3.0',
      app_version: '0.3.0',
      needs_reinstall: true,
      update_available: false,
    });
    renderCard(runtime());
    await waitFor(() =>
      expect(screen.getByTestId('blender-install-shim')).toHaveTextContent(t.blender.shimRepair)
    );
    expect(screen.getByTestId('blender-shim-hint')).toHaveTextContent('~/.local/bin/colab-blender');
  });

  it('does not nag about an up-to-date shortcut, and explains a foreign file or a system launcher', async () => {
    setMockCliShim({ installed: true, target_exists: true, target_version: '0.2.5', app_version: '0.2.5' });
    const { unmount } = render(
      <ServiceCard
        serviceId="blender"
        config={config}
        runtime={runtime()}
        models={models}
        t={t}
        busy={false}
        useDriveCache={true}
        driveStatus="mounted"
        onConfigChange={vi.fn()}
        onStart={vi.fn()}
        onStop={vi.fn()}
        onOpenPlayground={vi.fn()}
      />
    );
    await waitFor(() =>
      expect(screen.getByTestId('blender-install-shim')).toHaveTextContent(t.blender.shimReinstall)
    );
    expect(screen.queryByTestId('blender-shim-hint')).not.toBeInTheDocument();
    unmount();

    const user = userEvent.setup();
    setMockCliShim({ installed: false, conflict: true, target_exists: false });
    const first = renderCardUnmountable(runtime());
    expect(await screen.findByTestId('blender-shim-hint')).toHaveTextContent(/never overwritten/);
    await user.click(screen.getByTestId('blender-install-shim'));
    expect(await screen.findByTestId('blender-shim-note')).toHaveTextContent(t.blender.shimFailed);
    first.unmount();

    setMockCliShim({ installed: false, conflict: false, system_provided: true, command: 'colab-blender' });
    renderCard(runtime());
    expect(await screen.findByTestId('blender-shim-hint')).toHaveTextContent(t.blender.shimSystemHint);
  });

  it('opens the skill modal', async () => {
    const user = userEvent.setup();
    renderCard(runtime());
    await user.click(screen.getByTestId('blender-open-skill'));
    expect(await screen.findByTestId('blender-skill-modal')).toBeInTheDocument();
  });

  it('moves focus into the skill dialog and gives it back to the button on Escape', async () => {
    const user = userEvent.setup();
    renderCard(runtime());
    const opener = screen.getByTestId('blender-open-skill');
    await user.click(opener);
    const modal = await screen.findByTestId('blender-skill-modal');
    expect(modal.contains(document.activeElement)).toBe(true);
    await user.keyboard('{Escape}');
    expect(screen.queryByTestId('blender-skill-modal')).not.toBeInTheDocument();
    expect(opener).toHaveFocus();
  });

  it('closes the skill dialog on a click on the dimmed backdrop, not on a click inside it', async () => {
    const user = userEvent.setup();
    renderCard(runtime());
    await user.click(screen.getByTestId('blender-open-skill'));
    const modal = await screen.findByTestId('blender-skill-modal');
    await user.click(await screen.findByTestId('blender-skill-custom-path'));
    expect(screen.getByTestId('blender-skill-modal')).toBeInTheDocument();
    await user.click(modal);
    expect(screen.queryByTestId('blender-skill-modal')).not.toBeInTheDocument();
  });
});

describe('service view routing', () => {
  it('has no playground view for Blender (it used to fall through to TTS)', () => {
    expect(viewForService('blender')).toBeNull();
    expect(viewForService('qwen_vl')).toBe('chat');
    expect(viewForService('flux')).toBe('flux');
    expect(viewForService('tts_tr')).toBe('tts');
    expect(viewForInferenceService('tts_tr')).toBe('tts');
  });
});

describe('BlenderSkillModal', () => {
  it('shows a badge per target state', async () => {
    setMockSkillTarget({ id: 'claude', path: '/c', state: 'update_available', installed_version: '0.9.0', bundled_version: '1.0.0' });
    setMockSkillTarget({ id: 'codex', path: '/x', state: 'up_to_date', installed_version: '1.0.0', bundled_version: '1.0.0' });
    setMockSkillTarget({ id: 'antigravity', path: '/a', state: 'managed_externally', installed_version: null, bundled_version: '1.0.0' });
    render(<BlenderSkillModal t={t} onClose={vi.fn()} />);
    expect(await screen.findByTestId('blender-skill-state-claude')).toHaveTextContent(t.blender.skill.states.update_available);
    expect(screen.getByTestId('blender-skill-state-codex')).toHaveTextContent(t.blender.skill.states.up_to_date);
    expect(screen.getByTestId('blender-skill-state-antigravity')).toHaveTextContent(t.blender.skill.states.managed_externally);
    expect(screen.getByTestId('blender-skill-state-custom')).toHaveTextContent(t.blender.skill.states.not_installed);
  });

  it.each(['managed_externally', 'tool_not_installed', 'newer_installed'] as const)(
    'disables the install button for %s',
    async (state) => {
      setMockSkillTarget({ id: 'claude', path: '/c', state, installed_version: null, bundled_version: '1.0.0' });
      render(<BlenderSkillModal t={t} onClose={vi.fn()} />);
      await screen.findByTestId('blender-skill-state-claude');
      expect(screen.getByTestId('blender-skill-install-claude')).toBeDisabled();
    }
  );

  it('installs a fresh target and reloads its state', async () => {
    const user = userEvent.setup();
    render(<BlenderSkillModal t={t} onClose={vi.fn()} />);
    await screen.findByTestId('blender-skill-state-claude');
    await user.click(screen.getByTestId('blender-skill-install-claude'));
    expect(await screen.findByTestId('blender-skill-notice')).toHaveTextContent('Skill installed');
    await waitFor(() =>
      expect(screen.getByTestId('blender-skill-state-claude')).toHaveTextContent(t.blender.skill.states.up_to_date)
    );
  });

  it('asks for confirmation before overwriting a locally modified skill', async () => {
    const user = userEvent.setup();
    setMockSkillTarget({ id: 'claude', path: '/c/SKILL.md', state: 'locally_modified', installed_version: '1.0.0', bundled_version: '1.0.0' });
    render(<BlenderSkillModal t={t} onClose={vi.fn()} />);
    await screen.findByTestId('blender-skill-state-claude');
    await user.click(screen.getByTestId('blender-skill-install-claude'));
    // Nothing was written yet: the confirmation is showing and the state is unchanged.
    const confirm = screen.getByTestId('blender-skill-confirm-claude');
    expect(within(confirm).getByText(t.blender.skill.overwriteConfirm)).toBeInTheDocument();
    expect(screen.getByTestId('blender-skill-state-claude')).toHaveTextContent(t.blender.skill.states.locally_modified);
    await user.click(screen.getByTestId('blender-skill-confirm-yes-claude'));
    expect(await screen.findByTestId('blender-skill-notice')).toHaveTextContent('/c/SKILL.md.bak');
    await waitFor(() =>
      expect(screen.getByTestId('blender-skill-state-claude')).toHaveTextContent(t.blender.skill.states.up_to_date)
    );
  });

  it('can cancel the overwrite confirmation', async () => {
    const user = userEvent.setup();
    setMockSkillTarget({ id: 'claude', path: '/c', state: 'locally_modified', installed_version: '1.0.0', bundled_version: '1.0.0' });
    render(<BlenderSkillModal t={t} onClose={vi.fn()} />);
    await screen.findByTestId('blender-skill-state-claude');
    await user.click(screen.getByTestId('blender-skill-install-claude'));
    await user.click(within(screen.getByTestId('blender-skill-confirm-claude')).getByText(t.blender.skill.cancel));
    expect(screen.queryByTestId('blender-skill-confirm-claude')).not.toBeInTheDocument();
    expect(screen.getByTestId('blender-skill-state-claude')).toHaveTextContent(t.blender.skill.states.locally_modified);
  });

  it('requires a path for the custom target', async () => {
    const user = userEvent.setup();
    render(<BlenderSkillModal t={t} onClose={vi.fn()} />);
    await screen.findByTestId('blender-skill-state-custom');
    expect(screen.getByTestId('blender-skill-install-custom')).toBeDisabled();
    await user.type(screen.getByTestId('blender-skill-custom-path'), '/tmp/skills');
    expect(screen.getByTestId('blender-skill-install-custom')).toBeEnabled();
  });

  it('shows the real state of the custom folder once a path is typed', async () => {
    const user = userEvent.setup();
    render(<BlenderSkillModal t={t} onClose={vi.fn()} />);
    await screen.findByTestId('blender-skill-state-custom');
    const input = screen.getByTestId('blender-skill-custom-path');

    // Not a usable folder: its own badge and explanation, and nothing can be installed.
    await user.type(input, 'relative/skills');
    await waitFor(() =>
      expect(screen.getByTestId('blender-skill-state-custom')).toHaveTextContent(t.blender.skill.states.invalid_path)
    );
    expect(screen.getByTestId('blender-skill-custom-invalid')).toHaveTextContent(t.blender.skill.customInvalid);
    expect(screen.getByTestId('blender-skill-install-custom')).toBeDisabled();

    // A real folder: the file that will be written is shown; installing flips the badge.
    await user.clear(input);
    await user.type(input, '/srv/agents/skills');
    expect(await screen.findByTestId('blender-skill-custom-resolved')).toHaveTextContent(
      '/srv/agents/skills/colab-blender/SKILL.md'
    );
    expect(screen.getByTestId('blender-skill-state-custom')).toHaveTextContent(t.blender.skill.states.not_installed);
    await user.click(screen.getByTestId('blender-skill-install-custom'));
    expect(await screen.findByTestId('blender-skill-notice')).toHaveTextContent('/srv/agents/skills/colab-blender/SKILL.md');
    await waitFor(() =>
      expect(screen.getByTestId('blender-skill-state-custom')).toHaveTextContent(t.blender.skill.states.up_to_date)
    );
    expect(screen.getByTestId('blender-skill-install-custom')).toHaveTextContent(t.blender.skill.reinstall);
  });

  it('remembers the custom folder, so reopening the dialog shows its state again', async () => {
    const user = userEvent.setup();
    const first = render(<BlenderSkillModal t={t} onClose={vi.fn()} />);
    await screen.findByTestId('blender-skill-state-custom');
    await user.type(screen.getByTestId('blender-skill-custom-path'), '/srv/agent/skills');
    await screen.findByTestId('blender-skill-custom-resolved');
    await user.click(screen.getByTestId('blender-skill-install-custom'));
    await screen.findByTestId('blender-skill-notice');
    first.unmount();

    render(<BlenderSkillModal t={t} onClose={vi.fn()} />);
    expect(await screen.findByTestId('blender-skill-custom-path')).toHaveValue('/srv/agent/skills');
    await waitFor(() =>
      expect(screen.getByTestId('blender-skill-state-custom')).toHaveTextContent(t.blender.skill.states.up_to_date)
    );
  });

  it('passes the custom folder to the backend (it used to be dropped)', async () => {
    const withPath = await getBlenderSkillTargets('  /opt/skills/  ');
    expect(withPath.find((x) => x.id === 'custom')).toMatchObject({
      state: 'not_installed',
      path: '/opt/skills/colab-blender/SKILL.md',
    });
    const without = await getBlenderSkillTargets();
    expect(without.find((x) => x.id === 'custom')).toMatchObject({ state: 'not_installed', path: '' });
    expect(without.filter((x) => x.id === 'custom')).toHaveLength(1);
  });

  it('says when a target is the same folder as another one', async () => {
    setMockSkillTarget({
      id: 'custom',
      path: '/c/SKILL.md',
      state: 'up_to_date',
      installed_version: '1.0.0',
      bundled_version: '1.0.0',
      duplicate_of: 'claude',
    });
    render(<BlenderSkillModal t={t} onClose={vi.fn()} />);
    expect(await screen.findByTestId('blender-skill-duplicate-custom')).toHaveTextContent('Claude Code');
  });

  it('closes on Escape', async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    render(<BlenderSkillModal t={t} onClose={onClose} />);
    await screen.findByTestId('blender-skill-state-claude');
    await user.keyboard('{Escape}');
    expect(onClose).toHaveBeenCalled();
  });
});
