import { act, render } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { createValueStore, useStoreSelector, useStoreValue } from './valueStore';

describe('createValueStore', () => {
  it('notifies subscribers only when the value reference changes', () => {
    const store = createValueStore<number[]>([]);
    const listener = vi.fn();
    const unsubscribe = store.subscribe(listener);
    const same = store.get();
    store.set(same);
    store.set((prev) => prev);
    expect(listener).not.toHaveBeenCalled();
    store.set((prev) => [...prev, 1]);
    expect(store.get()).toEqual([1]);
    expect(listener).toHaveBeenCalledTimes(1);
    unsubscribe();
    store.set([2]);
    expect(listener).toHaveBeenCalledTimes(1);
  });

  it('re-renders selector subscribers only when the selected value changes', () => {
    const store = createValueStore<number[]>([1]);
    let valueRenders = 0;
    let selectorRenders = 0;
    const Whole = () => {
      valueRenders += 1;
      return <span>{useStoreValue(store).length}</span>;
    };
    const Odd = () => {
      selectorRenders += 1;
      const odd = useStoreSelector(store, (v) => v.filter((x) => x % 2 === 1).length);
      return <span data-testid="odd">{odd}</span>;
    };
    const { getByTestId } = render(
      <>
        <Whole />
        <Odd />
      </>
    );
    expect(valueRenders).toBe(1);
    expect(selectorRenders).toBe(1);
    act(() => store.set((prev) => [...prev, 2]));
    expect(valueRenders).toBe(2);
    expect(selectorRenders).toBe(1);
    act(() => store.set((prev) => [...prev, 3]));
    expect(selectorRenders).toBe(2);
    expect(getByTestId('odd')).toHaveTextContent('2');
  });
});
