import { render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { mockState } from '../api/mock';
import { translations } from '../i18n/translations';
import { RouterPage } from './RouterPage';

describe('RouterPage accessibility', () => {
  it('names every control: the icon-only copy buttons say what they copy', () => {
    const t = translations.en;
    render(
      <RouterPage
        config={structuredClone(mockState.config)}
        openaiBaseUrl="http://127.0.0.1:8765/openai/v1"
        anthropicBaseUrl="http://127.0.0.1:8765/anthropic"
        compatBaseUrl="http://127.0.0.1:8765/v1"
        catalog={[]}
        t={t}
        onSaveConfig={vi.fn().mockResolvedValue(undefined)}
      />
    );
    for (const button of screen.getAllByRole('button')) {
      expect(button, button.outerHTML.slice(0, 120)).toHaveAccessibleName();
    }
    for (const label of [t.topbar.openaiRouter, t.topbar.anthropicRouter, 'Claude Code', 'Codex']) {
      expect(screen.getByRole('button', { name: `${t.snippets.copy}: ${label}` })).toBeInTheDocument();
    }
    expect(screen.getByRole('spinbutton', { name: t.settings.apiPort })).toBeInTheDocument();
  });
});
