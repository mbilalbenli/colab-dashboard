import { useCallback, useEffect, useRef, useState } from 'react';

export type ToastTone = 'info' | 'error';

export type ShowToast = (msg: string, tone?: ToastTone) => void;

/** Errors carry longer, actionable text, so they stay up longer than confirmations. */
export const TOAST_DURATION_MS: Record<ToastTone, number> = { info: 3000, error: 7000 };

/** The single app-wide toast slot with its auto-dismiss timer. */
export function useToast() {
  const [toast, setToast] = useState<{ text: string; tone: ToastTone } | null>(null);
  const toastTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const dismissToast = useCallback(() => {
    if (toastTimerRef.current) clearTimeout(toastTimerRef.current);
    toastTimerRef.current = null;
    setToast(null);
  }, []);
  const showToast = useCallback<ShowToast>((msg, tone = 'info') => {
    setToast({ text: msg, tone });
    // One timer for the single toast slot: an older timer must not dismiss a newer toast that
    // happens to carry the same text.
    if (toastTimerRef.current) clearTimeout(toastTimerRef.current);
    toastTimerRef.current = setTimeout(() => {
      toastTimerRef.current = null;
      setToast(null);
    }, TOAST_DURATION_MS[tone]);
  }, []);
  useEffect(
    () => () => {
      if (toastTimerRef.current) clearTimeout(toastTimerRef.current);
    },
    []
  );
  return { toast, showToast, dismissToast };
}
