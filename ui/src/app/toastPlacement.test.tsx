import { act, render } from '@testing-library/react';
import { useRef } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { toastLift, useToastAvoidance, type Box } from './toastPlacement';

const box = (left: number, top: number, right: number, bottom: number): Box => ({
  left,
  top,
  right,
  bottom,
});

describe('toastLift', () => {
  // 1024x700 window, toast in the bottom-right corner (measured from the real layout).
  const toast = box(564, 620, 1004, 680);

  it('stays put when nothing important is underneath', () => {
    expect(toastLift(toast, [box(265, 610, 561, 650)], 700)).toBe(0);
  });

  it('rises just above a primary action it would cover (Chat Send)', () => {
    const send = box(894, 617, 983, 659);
    const lift = toastLift(toast, [send], 700);
    expect(toast.bottom - lift).toBeLessThanOrEqual(send.top - 8);
    expect(lift).toBe(680 - (617 - 8));
  });

  it('keeps rising past a stack of actions until it is clear of all of them', () => {
    const start = box(648, 618, 896, 650);
    const higher = box(700, 560, 760, 600);
    const lift = toastLift(toast, [start, higher], 700);
    const moved = box(toast.left, toast.top - lift, toast.right, toast.bottom - lift);
    for (const b of [start, higher]) {
      const overlaps = !(moved.right <= b.left || moved.left >= b.right || moved.bottom <= b.top - 8 || moved.top >= b.bottom);
      expect(overlaps).toBe(false);
    }
  });

  it('never lifts the toast off the top half of the window', () => {
    const wall = Array.from({ length: 12 }, (_, i) => box(600, 640 - i * 60, 900, 680 - i * 60));
    expect(toastLift(toast, wall, 700)).toBeLessThanOrEqual(350);
  });
});

describe('useToastAvoidance', () => {
  afterEach(() => {
    vi.restoreAllMocks();
    document.body.innerHTML = '';
  });

  function Harness({ show }: { show: boolean }) {
    const regionRef = useRef<HTMLDivElement>(null);
    useToastAvoidance(regionRef, show ? 'toast-1' : null);
    return (
      <>
        <button type="button" className="btn btn-primary" data-testid="send">
          Send
        </button>
        <div ref={regionRef} className="toast-region" data-testid="region">
          {show && <div className="toast">Tour skipped</div>}
        </div>
      </>
    );
  }

  it('sets the lift CSS variable so the toast clears the primary button below it', () => {
    const rects = new Map<string, DOMRect>([
      ['send', { left: 894, top: 617, right: 983, bottom: 659, width: 89, height: 42 } as DOMRect],
      ['toast', { left: 564, top: 620, right: 1004, bottom: 680, width: 440, height: 60 } as DOMRect],
    ]);
    vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
      if (this.classList.contains('toast')) return rects.get('toast')!;
      if (this.getAttribute('data-testid') === 'send') return rects.get('send')!;
      return { left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 } as DOMRect;
    });
    vi.spyOn(window, 'innerHeight', 'get').mockReturnValue(700);
    vi.spyOn(window, 'requestAnimationFrame').mockImplementation((cb) => {
      cb(0);
      return 1;
    });

    const { getByTestId, rerender } = render(<Harness show={false} />);
    expect(getByTestId('region').style.getPropertyValue('--toast-lift')).toBe('0px');
    act(() => rerender(<Harness show={true} />));
    expect(getByTestId('region').style.getPropertyValue('--toast-lift')).toBe(`${680 - (617 - 8)}px`);
    act(() => rerender(<Harness show={false} />));
    expect(getByTestId('region').style.getPropertyValue('--toast-lift')).toBe('0px');
  });

  it('keeps the same lift when re-measured mid-transition (live DOM churn)', () => {
    let toastRect = { left: 564, top: 620, right: 1004, bottom: 680, width: 440, height: 60 } as DOMRect;
    const send = { left: 894, top: 617, right: 983, bottom: 659, width: 89, height: 42 } as DOMRect;
    vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
      if (this.classList.contains('toast')) return toastRect;
      if (this.getAttribute('data-testid') === 'send') return send;
      return { left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 } as DOMRect;
    });
    vi.spyOn(window, 'innerHeight', 'get').mockReturnValue(700);
    vi.spyOn(window, 'requestAnimationFrame').mockImplementation((cb) => {
      cb(0);
      return 1;
    });

    const { getByTestId } = render(<Harness show={true} />);
    const expected = `${680 - (617 - 8)}px`;
    expect(getByTestId('region').style.getPropertyValue('--toast-lift')).toBe(expected);
    // The `bottom` transition is half way: the toast is only partly lifted when a log line lands.
    toastRect = { ...toastRect, top: 585, bottom: 645 } as DOMRect;
    act(() => {
      window.dispatchEvent(new Event('resize'));
    });
    expect(getByTestId('region').style.getPropertyValue('--toast-lift')).toBe(expected);
  });
});
