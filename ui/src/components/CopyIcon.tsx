import React from 'react';
import { AlertTriangle, Check, Copy } from 'lucide-react';
import type { CopyState } from '../lib/useCopyFeedback';
import type { Translations } from '../i18n/translations';

interface CopyIconProps {
  status: CopyState;
  t: Translations;
  size?: number;
  idleColor?: string;
}

/** Copy / copied / copy-failed glyph shared by every copy-to-clipboard button. */
export const CopyIcon: React.FC<CopyIconProps> = ({ status, t, size = 13, idleColor }) => {
  if (status === 'copied') return <Check size={size} color="#10b981" aria-hidden="true" />;
  if (status === 'failed') {
    return (
      <AlertTriangle
        size={size}
        color="#f87171"
        role="img"
        aria-label={t.common.copyFailed}
        data-testid="copy-failed-icon"
      >
        <title>{t.common.copyFailed}</title>
      </AlertTriangle>
    );
  }
  return <Copy size={size} color={idleColor} aria-hidden="true" />;
};

/** Button text for a copy action: idle label, success label or the failure message. */
export function copyLabel(
  status: CopyState,
  idle: string,
  copied: string,
  t: Translations
): string {
  return status === 'copied' ? copied : status === 'failed' ? t.common.copyFailed : idle;
}
