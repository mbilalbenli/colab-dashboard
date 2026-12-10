import { useEffect, useRef } from 'react';
import { subscribeToBackendEvents, type BackendEventHandlers } from '../api/tauri';

/**
 * Subscribes to the Tauri backend events once for the component's lifetime. Handlers are read
 * through a ref, so callers may pass a fresh object every render without re-subscribing. The
 * set of subscribed events is fixed by the handlers present on mount.
 */
export function useBackendEvents(handlers: BackendEventHandlers): void {
  const handlersRef = useRef(handlers);
  handlersRef.current = handlers;

  useEffect(() => {
    const proxy: BackendEventHandlers = {};
    for (const key of Object.keys(handlersRef.current) as Array<keyof BackendEventHandlers>) {
      if (!handlersRef.current[key]) continue;
      (proxy as Record<string, (payload: unknown) => void>)[key] = (payload: unknown) =>
        (handlersRef.current[key] as ((p: unknown) => void) | undefined)?.(payload);
    }

    let disposed = false;
    let unsubscribe: (() => void) | null = null;
    void subscribeToBackendEvents(proxy).then((fn) => {
      // Subscribing is async: if we unmounted meanwhile, drop the listeners right away instead
      // of leaking them (StrictMode's mount/unmount/mount would otherwise double every event).
      if (disposed) fn();
      else unsubscribe = fn;
    });
    return () => {
      disposed = true;
      unsubscribe?.();
    };
  }, []);
}
