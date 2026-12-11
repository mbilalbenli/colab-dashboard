import type {
  CliShimStatus,
  SkillInstallResult,
  SkillTargetId,
  SkillTargetStatus,
} from '../types/api';
import { invoke, isTauriEnv } from './client';

/**
 * Blender skill / CLI shortcut commands (WP-K contract). Outside Tauri (browser preview, Vitest)
 * these run against an in-memory mock so the UI can be exercised without the backend.
 */

const MOCK_BUNDLED_VERSION = '1.0.0';

interface MockBlenderState {
  targets: SkillTargetStatus[];
  shim: CliShimStatus;
}

function freshMockState(): MockBlenderState {
  return {
    targets: [
      {
        id: 'claude',
        path: '~/.claude/skills/colab-blender/SKILL.md',
        state: 'not_installed',
        installed_version: null,
        bundled_version: MOCK_BUNDLED_VERSION,
      },
      {
        id: 'codex',
        path: '~/.agents/skills/colab-blender/SKILL.md',
        state: 'not_installed',
        installed_version: null,
        bundled_version: MOCK_BUNDLED_VERSION,
      },
      {
        id: 'antigravity',
        path: '~/.gemini/config/skills/colab-blender/SKILL.md',
        state: 'tool_not_installed',
        installed_version: null,
        bundled_version: MOCK_BUNDLED_VERSION,
      },
    ],
    shim: {
      path: '~/.local/bin/colab-blender',
      installed: false,
      on_path: true,
      command: 'colab-dashboard blender',
      target_exists: false,
      target_version: null,
    },
  };
}

let mock = freshMockState();

/** Test hook: restores the in-memory mock to its initial state. */
export function resetMockBlenderState(): void {
  mock = freshMockState();
}

/** Test hook: overrides a mock skill target. */
export function setMockSkillTarget(target: SkillTargetStatus): void {
  const idx = mock.targets.findIndex((x) => x.id === target.id);
  if (idx >= 0) mock.targets[idx] = target;
  else mock.targets.push(target);
}

export async function getBlenderSkillTargets(): Promise<SkillTargetStatus[]> {
  if (!isTauriEnv()) return structuredClone(mock.targets);
  return invoke<SkillTargetStatus[]>('get_blender_skill_targets');
}

export async function installBlenderSkill(
  target: SkillTargetId,
  customPath: string | null,
  overwriteModified: boolean
): Promise<SkillInstallResult> {
  if (!isTauriEnv()) {
    const entry = mock.targets.find((x) => x.id === target);
    if (!entry || entry.state === 'managed_externally' || entry.state === 'tool_not_installed') {
      throw new Error('Skill target is managed externally: not changed');
    }
    if (entry.state === 'locally_modified' && !overwriteModified) {
      throw new Error('Skill was modified locally: confirm to overwrite');
    }
    const backup = entry.state === 'locally_modified' ? `${entry.path}.bak` : null;
    entry.state = 'up_to_date';
    entry.installed_version = MOCK_BUNDLED_VERSION;
    return { path: entry.path, version: MOCK_BUNDLED_VERSION, backup_path: backup };
  }
  return invoke<SkillInstallResult>('install_blender_skill', {
    target,
    customPath,
    overwriteModified,
  });
}

export async function getCliShimStatus(): Promise<CliShimStatus> {
  if (!isTauriEnv()) return structuredClone(mock.shim);
  return invoke<CliShimStatus>('get_cli_shim_status');
}

export async function installCliShim(): Promise<CliShimStatus> {
  if (!isTauriEnv()) {
    mock.shim = {
      ...mock.shim,
      installed: true,
      command: 'colab-blender',
      target_exists: true,
      target_version: MOCK_BUNDLED_VERSION,
    };
    return structuredClone(mock.shim);
  }
  return invoke<CliShimStatus>('install_cli_shim');
}
