import React, { useEffect, useId, useState } from 'react';
import type { Translations } from '../../i18n/translations';

interface NumberFieldProps {
  value: number;
  min: number;
  max: number;
  t: Translations;
  /** Called with a valid, in-range whole number (live while typing, and again after a blur clamp). */
  onCommit: (value: number) => void;
  ariaLabel?: string;
  title?: string;
  testId?: string;
  style?: React.CSSProperties;
}

type Note = { kind: 'range' } | { kind: 'clamped' | 'reverted'; value: number } | null;

function parseWhole(raw: string): number | null {
  if (raw.trim() === '') return null;
  const n = Number(raw);
  return Number.isFinite(n) ? Math.round(n) : null;
}

/**
 * Number input that keeps a free-text draft: typing never clamps, so the field can be cleared
 * and '15' -> backspace -> '30' reads '30' instead of '130'. Valid in-range values are committed
 * live; out-of-range text shows an inline message and is clamped (or an empty field restored)
 * on blur.
 */
export const NumberField: React.FC<NumberFieldProps> = ({
  value,
  min,
  max,
  t,
  onCommit,
  ariaLabel,
  title,
  testId,
  style,
}) => {
  const [draft, setDraft] = useState(String(value));
  const [note, setNote] = useState<Note>(null);
  const noteId = useId();

  // Adopt external changes (config reload) without rewriting what the user is typing.
  useEffect(() => {
    setDraft((prev) => (parseWhole(prev) === value ? prev : String(value)));
  }, [value]);

  const fill = (msg: string, extra: Record<string, number> = {}) =>
    Object.entries({ min, max, ...extra }).reduce(
      (acc, [k, v]) => acc.replace(`{${k}}`, String(v)),
      msg
    );

  const handleChange = (raw: string) => {
    setDraft(raw);
    const n = parseWhole(raw);
    if (n !== null && n >= min && n <= max) {
      setNote(null);
      onCommit(n);
    } else {
      setNote({ kind: 'range' });
    }
  };

  const handleBlur = () => {
    const n = parseWhole(draft);
    if (n === null) {
      setDraft(String(value));
      setNote({ kind: 'reverted', value });
      return;
    }
    const clamped = Math.max(min, Math.min(max, n));
    setDraft(String(clamped));
    if (clamped !== n) {
      setNote({ kind: 'clamped', value: clamped });
      onCommit(clamped);
    } else {
      setNote(null);
      onCommit(clamped);
    }
  };

  const message =
    note === null
      ? null
      : note.kind === 'range'
        ? fill(t.settings.numberRange)
        : note.kind === 'clamped'
          ? fill(t.settings.numberClamped, { value: note.value })
          : fill(t.settings.numberReverted, { value: note.value });

  return (
    <span style={{ display: 'inline-flex', flexDirection: 'column', alignItems: 'flex-end' }}>
      <input
        className="input"
        type="number"
        min={min}
        max={max}
        title={title}
        data-testid={testId}
        aria-label={ariaLabel}
        aria-invalid={note?.kind === 'range' ? true : undefined}
        aria-describedby={message ? noteId : undefined}
        style={{ width: 76, textAlign: 'right', ...style }}
        value={draft}
        onChange={(e) => handleChange(e.target.value)}
        onBlur={handleBlur}
      />
      {message && (
        <span
          id={noteId}
          role={note?.kind === 'range' ? 'alert' : 'status'}
          data-testid={testId ? `${testId}-message` : undefined}
          style={{
            fontSize: 11,
            marginTop: 2,
            maxWidth: 220,
            textAlign: 'right',
            color: note?.kind === 'range' ? '#f87171' : 'var(--text-muted)',
          }}
        >
          {message}
        </span>
      )}
    </span>
  );
};
