import type { DarkSelectOption } from '../DarkSelect';

export const GPU_OPTIONS: DarkSelectOption[] = [
  { value: 'T4', label: 'T4', badge: '16 GB' },
  { value: 'L4', label: 'L4', badge: '24 GB' },
  { value: 'A100', label: 'A100', badge: '40 GB' },
  { value: 'H100', label: 'H100', badge: '80 GB' },
  { value: 'G4', label: 'G4', badge: '96 GB' },
];

export function formatAccountTime(iso: string | null | undefined): string | null {
  if (!iso) return null;
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' });
}
