import { describe, expect, it } from 'vitest';
import {
  isTourSection,
  remainingTourSections,
  resolveTourSteps,
  setupProgress,
  shouldAutoStartTour,
  tourExitEffects,
  tourProgress,
  type AutoTourInput,
} from './guidance';
import { TOUR_SECTION_ORDER, TOUR_STEPS } from './tourSteps';
import { translations } from '../i18n/translations';

const base: AutoTourInput = {
  view: 'chat',
  ready: true,
  completed: [],
  prompted: new Set(),
  setupCardVisible: false,
  tourOpen: false,
};

describe('guidance state machine: auto-start', () => {
  it('opens a page tour on the first visit of a never-seen page', () => {
    expect(shouldAutoStartTour(base)).toBe(true);
  });

  it('waits until state and tutorial SHA are loaded', () => {
    expect(shouldAutoStartTour({ ...base, ready: false })).toBe(false);
  });

  it('never re-opens a finished or skipped page (returning user)', () => {
    expect(shouldAutoStartTour({ ...base, completed: ['chat'] })).toBe(false);
  });

  it('prompts a page at most once per session even if it was closed without persisting', () => {
    expect(shouldAutoStartTour({ ...base, prompted: new Set(['chat']) })).toBe(false);
  });

  it('does not stack on a tour that is already open', () => {
    expect(shouldAutoStartTour({ ...base, tourOpen: true })).toBe(false);
  });

  it('pages without a tour never auto-open one', () => {
    expect(shouldAutoStartTour({ ...base, view: 'machines' })).toBe(false);
    expect(shouldAutoStartTour({ ...base, view: 'router' })).toBe(false);
  });

  it('holds the dashboard tour while the setup checklist is on screen, then releases it', () => {
    const dash = { ...base, view: 'dashboard' };
    expect(shouldAutoStartTour({ ...dash, setupCardVisible: true })).toBe(false);
    expect(shouldAutoStartTour({ ...dash, setupCardVisible: false })).toBe(true);
    // The setup card only gates the dashboard; other pages still teach on first visit.
    expect(shouldAutoStartTour({ ...base, setupCardVisible: true })).toBe(true);
  });
});

describe('guidance state machine: exits', () => {
  it('finishing completes the page silently', () => {
    expect(tourExitEffects('finished', 'chat', [])).toEqual({ complete: ['chat'], feedback: null });
  });

  it('skipping completes only this page and explains how to replay it', () => {
    expect(tourExitEffects('skipped', 'flux', ['chat'])).toEqual({
      complete: ['flux'],
      feedback: 'skipped',
    });
  });

  it('does not re-persist a page that is already completed (replay then skip)', () => {
    expect(tourExitEffects('skipped', 'chat', ['chat']).complete).toEqual([]);
  });

  it('"skip all" completes every remaining page so no other page auto-opens', () => {
    const { complete, feedback } = tourExitEffects('skippedAll', 'dashboard', ['chat']);
    expect(feedback).toBe('skippedAll');
    expect(complete).toEqual(TOUR_SECTION_ORDER.filter((s) => s !== 'chat'));
    const after = ['chat', ...complete];
    for (const view of TOUR_SECTION_ORDER) {
      expect(shouldAutoStartTour({ ...base, view, completed: after })).toBe(false);
    }
  });

  it('reports progress and remaining pages', () => {
    expect(remainingTourSections(TOUR_SECTION_ORDER)).toEqual([]);
    expect(tourProgress(['chat', 'logs', 'not-a-section'])).toEqual({
      done: 2,
      total: TOUR_SECTION_ORDER.length,
    });
    expect(isTourSection('settings')).toBe(true);
    expect(isTourSection('machines')).toBe(false);
  });
});

describe('guidance: step anchoring', () => {
  const steps = [{ target: 'a' }, { target: 'b' }, { target: 'c' }];

  it('drops steps whose anchor is not rendered', () => {
    expect(resolveTourSteps(steps, (t) => t !== 'b')).toEqual([{ target: 'a' }, { target: 'c' }]);
  });

  it('keeps all steps (centered) when no anchor is rendered at all', () => {
    expect(resolveTourSteps(steps, () => false)).toEqual(steps);
  });
});

describe('guidance: setup checklist progress', () => {
  it('counts only confirmed items and treats "still checking" as not done', () => {
    expect(setupProgress([true, null, false])).toEqual({ done: 1, total: 3, allReady: false });
    expect(setupProgress([true, true, true])).toEqual({ done: 3, total: 3, allReady: true });
  });
});

describe('guidance content', () => {
  it('every tour step and section label is translated in every supported language', () => {
    const langs = Object.keys(translations) as Array<keyof typeof translations>;
    for (const section of TOUR_SECTION_ORDER) {
      expect(TOUR_STEPS[section].length).toBeGreaterThan(0);
      for (const lang of langs) {
        expect(translations[lang].tour.sections[section].trim()).not.toBe('');
        for (const step of TOUR_STEPS[section]) {
          expect(step.title[lang]?.trim(), `${step.id} title ${lang}`).toBeTruthy();
          expect(step.body[lang]?.trim(), `${step.id} body ${lang}`).toBeTruthy();
        }
      }
    }
  });
});
