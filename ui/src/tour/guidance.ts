import type { TourSectionId } from '../types/api';
import { TOUR_SECTION_ORDER } from './tourSteps';

/**
 * Pure decision logic for first-run guidance. Persistence lives in the backend config
 * (`completed_tour_sections`, `onboarding_dismissed`); this module only decides what to show.
 *
 * Lifecycle of one page's tour:
 *   unseen --(first visit, nothing else competing)--> open --(Got it)--> finished
 *                                                       |--(Skip / X / Esc)--> skipped
 *                                                       '--(Skip all tips)--> every page completed
 * finished, skipped and "skip all" are all persisted as completed sections, so the tour never
 * auto-opens again until the user replays it (? menu / Settings) or the tour content changes
 * (TUTORIAL_SHA bump, which clears completion in the backend).
 */

export type TourExit = 'finished' | 'skipped' | 'skippedAll';

export function isTourSection(view: string): view is TourSectionId {
  return (TOUR_SECTION_ORDER as string[]).includes(view);
}

export interface AutoTourInput {
  /** Current page. Pages without a tour (router, machines) never auto-open one. */
  view: string;
  /** Dashboard state loaded and the tutorial SHA synced, so `completed` is trustworthy. */
  ready: boolean;
  completed: readonly string[];
  /** Pages already auto-prompted in this app session (avoids re-prompting after a close). */
  prompted: ReadonlySet<string>;
  /** The first-run setup checklist is on screen; it owns the user's attention first. */
  setupCardVisible: boolean;
  /** A tour is already open. */
  tourOpen: boolean;
}

export function shouldAutoStartTour(input: AutoTourInput): boolean {
  const { view, ready, completed, prompted, setupCardVisible, tourOpen } = input;
  if (!ready || tourOpen) return false;
  if (!isTourSection(view)) return false;
  if (completed.includes(view) || prompted.has(view)) return false;
  // Never stack a modal spotlight on top of the setup checklist: the setup card is the first
  // step, the dashboard tour follows once it is resolved or dismissed.
  if (view === 'dashboard' && setupCardVisible) return false;
  return true;
}

export function remainingTourSections(completed: readonly string[]): TourSectionId[] {
  return TOUR_SECTION_ORDER.filter((s) => !completed.includes(s));
}

export function tourProgress(completed: readonly string[]): { done: number; total: number } {
  const total = TOUR_SECTION_ORDER.length;
  return { done: total - remainingTourSections(completed).length, total };
}

/** Sections to persist as completed, and which feedback to give, when a tour closes. */
export function tourExitEffects(
  exit: TourExit,
  section: TourSectionId,
  completed: readonly string[]
): { complete: TourSectionId[]; feedback: 'skipped' | 'skippedAll' | null } {
  if (exit === 'skippedAll') {
    return { complete: remainingTourSections(completed), feedback: 'skippedAll' };
  }
  const complete = completed.includes(section) ? [] : [section];
  return { complete, feedback: exit === 'skipped' ? 'skipped' : null };
}

/**
 * Drop steps whose anchor is not on screen (e.g. a control that only renders for some models),
 * so the user never sees a coachmark pointing at nothing. If no anchor exists at all the steps are
 * kept and shown as centered cards rather than silently losing the tour.
 */
export function resolveTourSteps<T extends { target: string }>(
  steps: readonly T[],
  hasTarget: (target: string) => boolean
): T[] {
  const present = steps.filter((s) => hasTarget(s.target));
  return present.length > 0 ? present : [...steps];
}

/** Setup checklist progress for the onboarding card. `null` means "still checking". */
export function setupProgress(items: ReadonlyArray<boolean | null>): {
  done: number;
  total: number;
  allReady: boolean;
} {
  const done = items.filter((v) => v === true).length;
  return { done, total: items.length, allReady: done === items.length };
}
