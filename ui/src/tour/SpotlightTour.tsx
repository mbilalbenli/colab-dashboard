import React, { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ChevronLeft, ChevronRight, Check, X } from 'lucide-react';
import type { LanguageCode, TourSectionId } from '../types/api';
import type { Translations } from '../i18n/translations';
import { TOUR_SECTION_ORDER, TOUR_STEPS } from './tourSteps';
import { resolveTourSteps, type TourExit } from './guidance';

interface SpotlightTourProps {
  activeSection: TourSectionId | null;
  completedSections: string[];
  language: LanguageCode;
  t: Translations;
  onSelectSection: (section: TourSectionId) => void;
  /** Called once when the tour closes: finished (Got it), skipped (Skip/X/Esc) or skip-all. */
  onExit: (section: TourSectionId, exit: TourExit) => void;
}

interface TargetRect {
  top: number;
  left: number;
  width: number;
  height: number;
}

const PAD = 8;

export const SpotlightTour: React.FC<SpotlightTourProps> = ({
  activeSection,
  completedSections,
  language,
  t,
  onSelectSection,
  onExit,
}) => {
  const [stepIdx, setStepIdx] = useState(0);
  const [rect, setRect] = useState<TargetRect | null>(null);
  const [cardHeight, setCardHeight] = useState(195);
  const cardRef = useRef<HTMLDivElement | null>(null);
  const primaryRef = useRef<HTMLButtonElement | null>(null);
  const titleId = useId();
  const bodyId = useId();

  // Only anchor steps whose target is on screen (a control may not render for every model).
  const steps = useMemo(
    () =>
      activeSection
        ? resolveTourSteps(
            TOUR_STEPS[activeSection],
            (target) => document.querySelector(`[data-tour="${target}"]`) != null
          )
        : [],
    [activeSection]
  );
  const currentStep = steps[stepIdx] ?? null;

  useEffect(() => {
    setStepIdx(0);
  }, [activeSection]);

  const measure = useCallback(() => {
    if (!currentStep) {
      setRect(null);
      return;
    }
    const el = document.querySelector(`[data-tour="${currentStep.target}"]`) as HTMLElement | null;
    if (!el) {
      setRect(null);
      return;
    }
    const r = el.getBoundingClientRect();
    setRect({
      top: Math.max(4, r.top - PAD),
      left: Math.max(4, r.left - PAD),
      width: r.width + PAD * 2,
      height: r.height + PAD * 2,
    });
  }, [currentStep]);

  useEffect(() => {
    if (!currentStep) return;
    const el = document.querySelector(`[data-tour="${currentStep.target}"]`) as HTMLElement | null;
    if (el) {
      el.scrollIntoView({ behavior: 'smooth', block: 'center', inline: 'nearest' });
    }
    // Measure immediately and again after smooth scroll settles
    measure();
    const t1 = setTimeout(measure, 120);
    const t2 = setTimeout(measure, 340);

    window.addEventListener('resize', measure);
    window.addEventListener('scroll', measure, true);
    return () => {
      clearTimeout(t1);
      clearTimeout(t2);
      window.removeEventListener('resize', measure);
      window.removeEventListener('scroll', measure, true);
    };
  }, [currentStep, measure]);

  // Return focus to whatever the user was on before the tour took over.
  const isOpen = activeSection != null;
  useEffect(() => {
    if (!isOpen) return;
    const previous = document.activeElement as HTMLElement | null;
    return () => {
      if (previous && previous.isConnected && typeof previous.focus === 'function') {
        previous.focus({ preventScroll: true });
      }
    };
  }, [isOpen]);

  // Move focus into the coachmark when it opens (or when the focused control just became
  // disabled, e.g. Back on the first step). Keep it where it is while the user steps with Back.
  useEffect(() => {
    if (!currentStep) return;
    const card = cardRef.current;
    const active = document.activeElement as HTMLButtonElement | null;
    if (card && active && card.contains(active) && !active.disabled) return;
    primaryRef.current?.focus({ preventScroll: true });
  }, [currentStep]);

  // Place the card using its real height rather than a guess, so it never overlaps the target.
  // Intentionally runs after every render: the card height can change with any content/layout update,
  // and the >1px guard stops the setState from looping.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  useLayoutEffect(() => {
    const h = cardRef.current?.offsetHeight;
    if (h && Math.abs(h - cardHeight) > 1) setCardHeight(h);
  });

  useEffect(() => {
    if (!activeSection) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        onExit(activeSection, 'skipped');
        return;
      }
      if (e.key === 'Tab' && cardRef.current) {
        // aria-modal: keep Tab cycling inside the coachmark.
        const focusables = Array.from(
          cardRef.current.querySelectorAll<HTMLElement>('button:not(:disabled)')
        );
        if (focusables.length === 0) return;
        const first = focusables[0];
        const last = focusables[focusables.length - 1];
        const active = document.activeElement;
        if (!cardRef.current.contains(active)) {
          e.preventDefault();
          first.focus();
        } else if (e.shiftKey && active === first) {
          e.preventDefault();
          last.focus();
        } else if (!e.shiftKey && active === last) {
          e.preventDefault();
          first.focus();
        }
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [activeSection, onExit]);

  if (!activeSection || !currentStep) return null;

  const isLast = stepIdx === steps.length - 1;

  const handleNext = () => {
    if (isLast) {
      onExit(activeSection, 'finished');
    } else {
      setStepIdx((i) => i + 1);
    }
  };

  const handleSkip = () => onExit(activeSection, 'skipped');
  const handleSkipAll = () => onExit(activeSection, 'skippedAll');

  // Compute floating popover coordinates within viewport
  const cardWidth = 340;
  const cardHeightEst = cardHeight;
  const vw = typeof window !== 'undefined' ? window.innerWidth : 1200;
  const vh = typeof window !== 'undefined' ? window.innerHeight : 800;

  let cardTop = Math.round((vh - cardHeightEst) / 2);
  let cardLeft = Math.round((vw - cardWidth) / 2);

  if (rect) {
    const spaceBelow = vh - (rect.top + rect.height);
    const spaceAbove = rect.top;
    if (spaceBelow >= cardHeightEst + 16) {
      cardTop = rect.top + rect.height + 12;
      cardLeft = Math.min(Math.max(12, rect.left), vw - cardWidth - 12);
    } else if (spaceAbove >= cardHeightEst + 16) {
      cardTop = rect.top - cardHeightEst - 12;
      cardLeft = Math.min(Math.max(12, rect.left), vw - cardWidth - 12);
    } else {
      cardTop = Math.min(Math.max(12, rect.top), vh - cardHeightEst - 12);
      const spaceRight = vw - (rect.left + rect.width);
      cardLeft =
        spaceRight >= cardWidth + 16
          ? rect.left + rect.width + 12
          : Math.max(12, rect.left - cardWidth - 12);
    }
  }

  return (
    <div
      className="tour-overlay"
      role="dialog"
      aria-modal="true"
      aria-labelledby={titleId}
      aria-describedby={bodyId}
    >
      {/* Darkened backdrop with spotlight cutout */}
      {rect ? (
        <div
          className="tour-spotlight"
          style={{
            top: rect.top,
            left: rect.left,
            width: rect.width,
            height: rect.height,
          }}
        />
      ) : (
        <div className="tour-backdrop-full" />
      )}

      {/* Floating Coachmark Card */}
      <div
        ref={cardRef}
        className="tour-card"
        style={{
          top: cardTop,
          left: cardLeft,
          width: cardWidth,
        }}
      >
        <div className="tour-card-top">
          <span className="tour-step-badge">
            {t.tour.sections[activeSection]} · {stepIdx + 1} / {steps.length}
          </span>
          <button
            type="button"
            className="btn btn-ghost btn-icon tour-close"
            onClick={handleSkip}
            aria-label={t.tour.close}
            title={t.tour.close}
          >
            <X size={14} aria-hidden="true" />
          </button>
        </div>

        <h4 id={titleId} className="tour-card-title">
          {currentStep.title[language]}
        </h4>
        <p id={bodyId} className="tour-card-body">
          {currentStep.body[language]}
        </p>

        {/* Section switcher pills */}
        <div className="tour-sections-bar">
          {TOUR_SECTION_ORDER.map((sec) => {
            const done = completedSections.includes(sec);
            const isCur = sec === activeSection;
            return (
              <button
                key={sec}
                type="button"
                className={`tour-sec-pill ${isCur ? 'active' : ''} ${done ? 'done' : ''}`}
                aria-current={isCur ? 'step' : undefined}
                onClick={() => onSelectSection(sec)}
              >
                {done && <Check size={10} />}
                <span>{t.tour.sections[sec]}</span>
              </button>
            );
          })}
        </div>

        <div className="tour-card-actions">
          <button type="button" className="btn btn-ghost btn-sm" onClick={handleSkip}>
            {t.tour.skip}
          </button>
          <div className="tour-card-nav">
            <button
              type="button"
              className="btn btn-sm"
              disabled={stepIdx === 0}
              onClick={() => setStepIdx((i) => Math.max(0, i - 1))}
            >
              <ChevronLeft size={13} />
              {t.tour.back}
            </button>
            <button
              ref={primaryRef}
              type="button"
              className="btn btn-primary btn-sm"
              onClick={handleNext}
            >
              {isLast ? t.tour.gotIt : t.tour.next}
              {isLast ? <Check size={13} /> : <ChevronRight size={13} />}
            </button>
          </div>
        </div>
        <button type="button" className="tour-skip-all" onClick={handleSkipAll}>
          {t.tour.skipAll}
        </button>
      </div>
    </div>
  );
};
