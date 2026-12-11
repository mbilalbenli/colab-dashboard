import { beforeEach, describe, expect, it, vi } from 'vitest';

const invoke = vi.fn();
vi.mock('../client', () => ({
  isTauriEnv: () => true,
  invoke: (...args: unknown[]) => invoke(...args),
}));

import { getBlenderSkillTargets, installBlenderSkill } from '../blender';

describe('Blender skill commands (Tauri)', () => {
  beforeEach(() => {
    invoke.mockReset();
    invoke.mockResolvedValue([]);
  });

  it('sends the custom folder with the status request so the custom row has a real state', async () => {
    await getBlenderSkillTargets('  /srv/agents/skills  ');
    expect(invoke).toHaveBeenCalledWith('get_blender_skill_targets', {
      customPath: '/srv/agents/skills',
    });
  });

  it('sends null when no custom folder is set', async () => {
    await getBlenderSkillTargets();
    await getBlenderSkillTargets('   ');
    await getBlenderSkillTargets(null);
    expect(invoke.mock.calls).toEqual([
      ['get_blender_skill_targets', { customPath: null }],
      ['get_blender_skill_targets', { customPath: null }],
      ['get_blender_skill_targets', { customPath: null }],
    ]);
  });

  it('installs into the same custom folder it reported on', async () => {
    invoke.mockResolvedValue({ path: '/srv/agents/skills/colab-blender/SKILL.md', version: '1.0.0' });
    await installBlenderSkill('custom', '/srv/agents/skills', false);
    expect(invoke).toHaveBeenCalledWith('install_blender_skill', {
      target: 'custom',
      customPath: '/srv/agents/skills',
      overwriteModified: false,
    });
  });
});
