import { useCallback, useEffect, useRef, useState } from 'react';

export type CopyState = 'idle' | 'copied' | 'failed';

/**
 * Clipboard copy with consistent success/failure feedback (same pattern as the onboarding
 * setup checklist). `copy` resolves to whether the write succeeded; the state falls back to
 * 'idle' after `resetMs`. With `key` the state is tracked per target (e.g. one id per row).
 */
export function useCopyFeedback(resetMs = 1800) {
  const [state, setState] = useState<{ key: string; status: CopyState }>({
    key: '',
    status: 'idle',
  });
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(
    () => () => {
      if (timerRef.current) clearTimeout(timerRef.current);
    },
    []
  );

  const copy = useCallback(
    async (text: string, key = ''): Promise<boolean> => {
      let ok = true;
      try {
        await navigator.clipboard.writeText(text);
      } catch {
        ok = false;
      }
      setState({ key, status: ok ? 'copied' : 'failed' });
      if (timerRef.current) clearTimeout(timerRef.current);
      timerRef.current = setTimeout(() => setState({ key: '', status: 'idle' }), resetMs);
      return ok;
    },
    [resetMs]
  );

  const statusFor = useCallback(
    (key = ''): CopyState => (state.key === key ? state.status : 'idle'),
    [state]
  );

  return { copy, statusFor };
}
