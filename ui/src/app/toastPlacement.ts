import { useLayoutEffect, useRef, type RefObject } from 'react';

export interface Box {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

/** Buttons a toast must never sit on top of (Send, Generate, Synthesize, Start, Save, ...). */
export const PRIMARY_ACTION_SELECTOR = '.btn-primary, .btn-success, [data-primary-action]';

/** The region's resting `bottom` offset; keep in sync with `.toast-region` in theme.css. */
const REGION_BOTTOM_PX = 20;

/** Clearance kept between a lifted toast and the action below it. */
const GAP_PX = 8;

function overlaps(a: Box, b: Box): boolean {
  return a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top - GAP_PX;
}

/**
 * How far (px) to raise a bottom-anchored toast so it covers none of `obstacles`.
 * Raising past one button can land on another, so it repeats until clear. The lift is capped at
 * half the window so the toast always stays in the lower half, where users expect it.
 */
export function toastLift(toast: Box, obstacles: readonly Box[], viewportHeight: number): number {
  const maxLift = Math.max(0, viewportHeight / 2);
  let lift = 0;
  for (let i = 0; i <= obstacles.length; i += 1) {
    const moved = { ...toast, top: toast.top - lift, bottom: toast.bottom - lift };
    const hits = obstacles.filter((o) => overlaps(moved, o));
    if (hits.length === 0) return lift;
    const needed = Math.max(...hits.map((o) => toast.bottom - (o.top - GAP_PX)));
    if (needed <= lift || needed > maxLift) return Math.min(Math.max(lift, needed), maxLift);
    lift = needed;
  }
  return Math.min(lift, maxLift);
}

/**
 * Keeps the toast region (bottom-right) clear of primary actions by setting `--toast-lift` on it.
 * Re-measures while a toast is visible whenever the page can move under it: resize, scroll and
 * DOM changes (navigating to a lazily loaded page, a composer appearing, ...).
 */
export function useToastAvoidance(regionRef: RefObject<HTMLElement | null>, toast: unknown): void {
  const liftRef = useRef(0);

  useLayoutEffect(() => {
    const region = regionRef.current;
    if (!region) return;
    const apply = (px: number) => {
      liftRef.current = px;
      region.style.setProperty('--toast-lift', `${px}px`);
    };
    if (toast == null) {
      apply(0);
      return;
    }

    let frame = 0;
    const measure = () => {
      frame = 0;
      const toastEl = region.querySelector('.toast');
      if (!toastEl) return;
      const r = toastEl.getBoundingClientRect();
      const viewportHeight = window.innerHeight;
      // Derive the un-lifted box from layout, not from the on-screen rect: while the `bottom`
      // transition (or the entry animation) runs, the rect is somewhere in between.
      const height = (toastEl as HTMLElement).offsetHeight || r.height;
      const bottom = viewportHeight - REGION_BOTTOM_PX;
      const base: Box = { left: r.left, right: r.right, top: bottom - height, bottom };
      const obstacles: Box[] = [];
      for (const el of Array.from(document.querySelectorAll(PRIMARY_ACTION_SELECTOR))) {
        if (region.contains(el)) continue;
        const b = el.getBoundingClientRect();
        if (b.width <= 0 || b.height <= 0 || b.bottom <= 0 || b.top >= viewportHeight) continue;
        obstacles.push({ left: b.left, top: b.top, right: b.right, bottom: b.bottom });
      }
      const next = toastLift(base, obstacles, viewportHeight);
      if (next !== liftRef.current) apply(next);
    };
    const schedule = () => {
      if (!frame) frame = window.requestAnimationFrame(measure);
    };

    measure();
    window.addEventListener('resize', schedule);
    document.addEventListener('scroll', schedule, true);
    const observer = new MutationObserver(schedule);
    observer.observe(document.body, { childList: true, subtree: true });
    return () => {
      if (frame) window.cancelAnimationFrame(frame);
      window.removeEventListener('resize', schedule);
      document.removeEventListener('scroll', schedule, true);
      observer.disconnect();
    };
  }, [regionRef, toast]);
}
