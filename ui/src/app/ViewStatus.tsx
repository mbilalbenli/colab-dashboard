import React from 'react';
import { AlertTriangle, Loader2, RefreshCw } from 'lucide-react';
import type { Translations } from '../i18n/translations';
import type { ViewId } from './Sidebar';

/** Fallback while a code-split page loads: says which page is on its way. */
export const ViewLoading: React.FC<{ t: Translations; view: ViewId }> = ({ t, view }) => (
  <div className="view-loading" role="status" aria-live="polite">
    <Loader2 size={16} className="spin" aria-hidden="true" />
    <span>{t.common.loadingView.replace('{page}', t.nav[view])}</span>
  </div>
);

interface ViewErrorBoundaryProps {
  t: Translations;
  onBack: () => void;
  children: React.ReactNode;
}

/**
 * Keeps a page that fails to load or render (typically a stale code-split chunk right after an
 * update) from blanking the whole window. Key it by view so navigating away starts fresh.
 */
export class ViewErrorBoundary extends React.Component<ViewErrorBoundaryProps, { failed: boolean }> {
  state = { failed: false };

  static getDerivedStateFromError(): { failed: boolean } {
    return { failed: true };
  }

  componentDidCatch(error: unknown): void {
    console.error('View failed to render', error);
  }

  render(): React.ReactNode {
    if (!this.state.failed) return this.props.children;
    const { t, onBack } = this.props;
    return (
      <div className="empty-state view-failed" role="alert">
        <AlertTriangle size={32} strokeWidth={1.5} aria-hidden="true" />
        <span className="empty-state-title">{t.boot.viewFailedTitle}</span>
        <span>{t.boot.viewFailedBody}</span>
        <div className="view-failed-actions">
          <button type="button" className="btn btn-sm" onClick={() => window.location.reload()}>
            <RefreshCw size={13} aria-hidden="true" />
            {t.boot.reload}
          </button>
          <button type="button" className="btn btn-sm btn-ghost" onClick={onBack}>
            {t.boot.backToDashboard}
          </button>
        </div>
      </div>
    );
  }
}
