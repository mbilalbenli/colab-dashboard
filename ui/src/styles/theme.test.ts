// @vitest-environment node
/// <reference types="vite/client" />
import { describe, expect, it } from 'vitest';
// @ts-expect-error -- the UI has no Node typings; vitest itself runs on Node. (Vitest serves an
// empty string for CSS imports, `?raw` included, so the file is read from disk.)
import { readFileSync } from 'node:fs';

const css: string = readFileSync(new URL('./theme.css', import.meta.url), 'utf8');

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

  it('gives the default 1240px window two service columns, and the card footer never breaks mid-phrase', () => {
    const twoColumns = css.match(
      /@media \(max-width: (\d+)px\) \{\s*\.services-grid \{\s*grid-template-columns: repeat\(2,/
    );
    expect(twoColumns).not.toBeNull();
    expect(Number(twoColumns![1])).toBeGreaterThanOrEqual(1240);
    expect(rule('.service-meta')).toMatch(/flex-wrap:\s*wrap/);
    expect(rule('.service-meta > span')).toMatch(/white-space:\s*nowrap/);
  });

  it('draws no focus ring around a whole dialog: the reset comes after the global ring rule', () => {
    const ring = css.indexOf('[tabindex]:focus-visible {');
    const reset = css.indexOf('.modal-card:focus-visible,');
    expect(ring).toBeGreaterThan(-1);
    expect(reset).toBeGreaterThan(ring);
  });

  it('wraps the Active VM metrics at the default window size, with columns wide enough for a value', () => {
    const wrap = css.match(
      /@media \(max-width: (\d+)px\) \{\s*\.active-vm-metrics \{\s*grid-template-columns: repeat\(auto-fit, minmax\((\d+)px,/
    );
    expect(wrap).not.toBeNull();
    expect(Number(wrap![1])).toBeGreaterThanOrEqual(1240);
    expect(Number(wrap![2])).toBeGreaterThanOrEqual(150);
  });

  it('keeps room for the VM count on a narrow top bar, also with the update pill showing', () => {
    expect(css).toMatch(
      /\.topbar-actions:has\(\.topbar-update-pill\) \.topbar-snippets-label \{\s*display: none;/
    );
    expect(css).toMatch(
      /\.topbar-actions:has\(\.topbar-update-pill\) \.account-pill-email \{\s*max-width:/
    );
    expect(css).toMatch(/\.topbar-update-version \{\s*display: none;/);
  });

  it('sizes only the empty state\'s own icon, not the icons of buttons inside it', () => {
    expect(rule('.empty-state > svg')).toMatch(/width:\s*60px/);
    expect(css).not.toMatch(/\.empty-state svg\s*\{/);
  });

  it('does not underline a link that is styled as a button', () => {
    expect(rule('a.btn')).toMatch(/text-decoration:\s*none/);
  });
});
