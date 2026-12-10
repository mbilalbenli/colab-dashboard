import { useSyncExternalStore } from 'react';

type Listener = () => void;

/**
 * Minimal observable value for high-frequency UI state (live logs, MCP activity, update
 * progress). Keeping such state out of `App` means an event only re-renders the components
 * that subscribe to it instead of the whole app shell.
 */
export interface ValueStore<T> {
  get(): T;
  /** Replaces the value; listeners are only notified when the reference actually changes. */
  set(next: T | ((prev: T) => T)): void;
  subscribe(listener: Listener): () => void;
}

export function createValueStore<T>(initial: T): ValueStore<T> {
  let value = initial;
  const listeners = new Set<Listener>();
  return {
    get: () => value,
    set(next) {
      const resolved =
        typeof next === 'function' ? (next as (prev: T) => T)(value) : next;
      if (Object.is(resolved, value)) return;
      value = resolved;
      for (const listener of [...listeners]) listener();
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
}

/** Subscribes to the whole value; re-renders whenever the store's reference changes. */
export function useStoreValue<T>(store: ValueStore<T>): T {
  return useSyncExternalStore(store.subscribe, store.get, store.get);
}

/**
 * Subscribes to a derived value. The selector must return a primitive (or otherwise stable)
 * value: the component only re-renders when the selected value changes by `Object.is`.
 */
export function useStoreSelector<T, S>(store: ValueStore<T>, selector: (value: T) => S): S {
  const getSelected = () => selector(store.get());
  return useSyncExternalStore(store.subscribe, getSelected, getSelected);
}
