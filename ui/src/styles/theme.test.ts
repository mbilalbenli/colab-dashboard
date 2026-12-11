import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const css = readFileSync(
  resolve(dirname(fileURLToPath(import.meta.url)), 'theme.css'),
  'utf8'
);

/** Body of the first rule whose selector list is exactly `selector`. */
function rule(selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const match = css.match(new RegExp(`(?:^|\\n)${escaped}\\s*\\{([^}]*)\\}`));
  expect(match, `missing rule ${selector}`).not.toBeNull();
  return match![1];
}

describe('theme layout guards (jsdom has no layout, so these read the stylesheet)', () => {
  it('keeps the dashboard console from collapsing inside the scrolling page column', () => {
    // .content-area is a flex column that scrolls. A child with `overflow: hidden` has a zero
    // automatic minimum height and is squeezed to its border unless it refuses to shrink.
    expect(rule('.content-area')).toMatch(/display:\s*flex/);
    const consoleCard = rule('.console-card');
    expect(consoleCard).toMatch(/overflow:\s*hidden/);
    expect(consoleCard).toMatch(/flex-shrink:\s*0/);
  });

  it('never lets the top bar VM unit shrink away', () => {
    expect(css).toMatch(/\.topbar-vm-unit\s*\{[^}]*flex-shrink:\s*0/);
  });
});
