import React from 'react';
import type { LogEntry } from '../types/api';
import { formatClockTime } from '../lib/datetime';

/**
 * One console/log line. Memoized because log lists re-render on every appended entry and
 * every state poll; entries are immutable, so unchanged rows can skip rendering entirely.
 */
export const LogRow = React.memo(({ entry, locale }: { entry: LogEntry; locale: string }) => (
  <div className={`log-line ${entry.level}`}>
    <span className="log-ts">{formatClockTime(entry.timestamp, locale)}</span>
    <span className="log-src">[{entry.service ?? 'system'}]</span>
    <span className="log-msg">{entry.message}</span>
  </div>
));
LogRow.displayName = 'LogRow';
