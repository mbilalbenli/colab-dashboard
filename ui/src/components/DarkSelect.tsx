import React, { useEffect, useRef, useState } from 'react';
import { Check, ChevronDown } from 'lucide-react';

export interface DarkSelectOption {
  value: string;
  label: string;
  badge?: string;
}

interface DarkSelectProps {
  value: string;
  options: DarkSelectOption[];
  onChange: (value: string) => void;
  disabled?: boolean;
  placeholder?: string;
  ariaLabel?: string;
  style?: React.CSSProperties;
  dataTour?: string;
}

export const DarkSelect: React.FC<DarkSelectProps> = ({
  value,
  options,
  onChange,
  disabled = false,
  placeholder = '',
  ariaLabel,
  style,
  dataTour,
}) => {
  const [open, setOpen] = useState(false);
  const [activeIndex, setActiveIndex] = useState(-1);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);

  const selectedIndex = options.findIndex((o) => o.value === value);
  const selected = selectedIndex >= 0 ? options[selectedIndex] : null;

  useEffect(() => {
    if (!open) return;
    const handleOutside = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const handleEsc = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpen(false);
    };
    document.addEventListener('mousedown', handleOutside);
    document.addEventListener('keydown', handleEsc);
    return () => {
      document.removeEventListener('mousedown', handleOutside);
      document.removeEventListener('keydown', handleEsc);
    };
  }, [open]);

  useEffect(() => {
    if (open && listRef.current && activeIndex >= 0) {
      const el = listRef.current.children[activeIndex] as HTMLElement | undefined;
      el?.scrollIntoView({ block: 'nearest' });
    }
  }, [open, activeIndex]);

  const toggleOpen = () => {
    if (disabled) return;
    setOpen((prev) => {
      const next = !prev;
      if (next) setActiveIndex(selectedIndex >= 0 ? selectedIndex : 0);
      return next;
    });
  };

  const commitOption = (opt: DarkSelectOption) => {
    onChange(opt.value);
    setOpen(false);
  };

  const handleKeyDown = (e: React.KeyboardEvent) => {
    if (disabled) return;
    if (!open) {
      if (e.key === 'Enter' || e.key === ' ' || e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        setOpen(true);
        setActiveIndex(selectedIndex >= 0 ? selectedIndex : 0);
      }
      return;
    }
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      setActiveIndex((i) => (i + 1) % Math.max(1, options.length));
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      setActiveIndex((i) => (i - 1 + options.length) % Math.max(1, options.length));
    } else if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      if (activeIndex >= 0 && options[activeIndex]) {
        commitOption(options[activeIndex]);
      }
    } else if (e.key === 'Tab') {
      setOpen(false);
    }
  };

  return (
    <div
      ref={rootRef}
      className={`dark-select ${open ? 'open' : ''} ${disabled ? 'disabled' : ''}`}
      style={style}
      data-tour={dataTour}
    >
      <button
        type="button"
        className="dark-select-trigger"
        disabled={disabled}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-label={ariaLabel}
        onClick={toggleOpen}
        onKeyDown={handleKeyDown}
      >
        <span className="dark-select-value">
          {selected ? selected.label : placeholder}
        </span>
        {selected?.badge && <span className="dark-select-badge">{selected.badge}</span>}
        <ChevronDown size={14} className="dark-select-chevron" />
      </button>

      {open && (
        <div ref={listRef} className="dark-select-menu" role="listbox">
          {options.map((opt, idx) => {
            const isSelected = opt.value === value;
            const isActive = idx === activeIndex;
            return (
              <button
                key={opt.value}
                type="button"
                role="option"
                aria-selected={isSelected}
                className={`dark-select-option ${isSelected ? 'selected' : ''} ${
                  isActive ? 'active' : ''
                }`}
                onMouseEnter={() => setActiveIndex(idx)}
                onClick={() => commitOption(opt)}
              >
                <span className="dark-select-option-label">{opt.label}</span>
                <span className="dark-select-option-right">
                  {opt.badge && <span className="dark-select-badge">{opt.badge}</span>}
                  {isSelected && <Check size={13} color="var(--accent-text)" />}
                </span>
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
};
