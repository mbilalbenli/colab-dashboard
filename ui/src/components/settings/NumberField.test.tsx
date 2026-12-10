import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { useState } from 'react';
import { translations } from '../../i18n/translations';
import { NumberField } from './NumberField';

function Harness({ lang = 'en', onValue }: { lang?: 'tr' | 'en'; onValue?: (v: number) => void }) {
  const [v, setV] = useState(15);
  return (
    <NumberField
      t={translations[lang]}
      min={1}
      max={240}
      ariaLabel="idle"
      value={v}
      onCommit={(n) => {
        setV(n);
        onValue?.(n);
      }}
    />
  );
}

describe('NumberField', () => {
  it('can be cleared and retyped: 15 -> backspace x2 -> 30 yields 30, not 130', async () => {
    const user = userEvent.setup();
    render(<Harness />);
    const input = screen.getByLabelText('idle') as HTMLInputElement;
    await user.click(input);
    await user.keyboard('{Backspace}{Backspace}');
    expect(input.value).toBe('');
    await user.keyboard('30');
    expect(input.value).toBe('30');
  });

  it('shows an inline message while invalid and keeps the last valid value committed', async () => {
    const user = userEvent.setup();
    const onValue = vi.fn();
    render(<Harness onValue={onValue} />);
    const input = screen.getByLabelText('idle') as HTMLInputElement;
    await user.clear(input);
    expect(screen.getByRole('alert').textContent).toBe('Enter a whole number between 1 and 240.');
    expect(input).toHaveAttribute('aria-invalid', 'true');
    expect(onValue).not.toHaveBeenCalled();
  });

  it('clamps out-of-range input on blur and explains it', async () => {
    const user = userEvent.setup();
    const onValue = vi.fn();
    render(<Harness onValue={onValue} />);
    const input = screen.getByLabelText('idle') as HTMLInputElement;
    await user.clear(input);
    await user.type(input, '999');
    await user.tab();
    expect(input.value).toBe('240');
    expect(onValue).toHaveBeenLastCalledWith(240);
    expect(screen.getByRole('status').textContent).toBe('Adjusted to 240 (allowed: 1–240).');
  });

  it('restores the last value when left empty, with a Turkish message', async () => {
    const user = userEvent.setup();
    render(<Harness lang="tr" />);
    const input = screen.getByLabelText('idle') as HTMLInputElement;
    await user.clear(input);
    await user.tab();
    expect(input.value).toBe('15');
    expect(screen.getByRole('status').textContent).toBe('Değer boş bırakılamaz; 15 korundu.');
  });
});
