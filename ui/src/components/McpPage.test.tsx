import React, { useState } from 'react';
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { McpPage } from './McpPage';
import { translations } from '../i18n/translations';
import * as api from '../api/tauri';
import type { AppConfig, McpCallRecord } from '../types/api';

const t = translations.en;

function record(id: string, status: McpCallRecord['status']): McpCallRecord {
  return {
    id,
    timestamp: '2026-12-10T12:00:00Z',
    client_name: 'test-client',
    tool_name: `tool_${id}`,
    target_service: null,
    model_id: null,
    gpu: null,
    status,
    arguments_preview: '{}',
    result_preview: null,
    error: null,
    duration_ms: null,
    replay_recipe: null,
  };
}

const config = {
  api_port: 8765,
  mcp_enabled: true,
  mcp_port: 8766,
  mcp_require_approval: true,
} as AppConfig;

function deferred<T>() {
  let resolve!: (v: T) => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

/** Mirrors App: records live in parent state, live events replace a record by id. */
function Harness({
  initial,
  onReady,
}: {
  initial: McpCallRecord[];
  onReady: (api: { push: (r: McpCallRecord) => void; get: () => McpCallRecord[] }) => void;
}) {
  const [records, setRecords] = useState(initial);
  const ref = React.useRef(records);
  ref.current = records;
  React.useEffect(() => {
    onReady({
      push: (r) => setRecords((prev) => prev.map((x) => (x.id === r.id ? r : x))),
      get: () => ref.current,
    });
  }, [onReady]);
  return (
    <McpPage
      config={config}
      records={records}
      t={t}
      onSaveConfig={vi.fn().mockResolvedValue(undefined)}
      onRecordsChange={(updater) => setRecords(updater)}
    />
  );
}

describe('McpPage approvals', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  function pendingRow(toolName: string) {
    return screen.getByText(toolName, { selector: '.mcp-pending-row *' }).closest('.mcp-pending-row') as HTMLElement;
  }

  it('does not regress a call to running when the completed event beats the approve response', async () => {
    const approve = deferred<McpCallRecord>();
    vi.spyOn(api, 'approveMcpCall').mockImplementation(() => approve.promise);
    let harness!: { push: (r: McpCallRecord) => void; get: () => McpCallRecord[] };
    const user = userEvent.setup();
    render(<Harness initial={[record('a', 'pending_approval')]} onReady={(h) => (harness = h)} />);

    await user.click(within(pendingRow('tool_a')).getByRole('button', { name: new RegExp(t.mcp.approve) }));

    // Fast tool: backend emits running then completed before the approve IPC reply lands.
    act(() => {
      harness.push(record('a', 'running'));
      harness.push({ ...record('a', 'completed'), result_preview: '{"ok":true}', duration_ms: 12 });
    });
    await act(async () => {
      approve.resolve(record('a', 'running'));
    });

    expect(harness.get()[0].status).toBe('completed');
    expect(harness.get()[0].result_preview).toBe('{"ok":true}');
  });

  it('keeps each in-flight decision locked when approving several calls concurrently', async () => {
    const approveA = deferred<McpCallRecord>();
    const approveB = deferred<McpCallRecord>();
    vi.spyOn(api, 'approveMcpCall').mockImplementation((id) =>
      id === 'a' ? approveA.promise : approveB.promise
    );
    const reject = vi.spyOn(api, 'rejectMcpCall');
    const user = userEvent.setup();
    render(
      <Harness
        initial={[record('a', 'pending_approval'), record('b', 'pending_approval')]}
        onReady={() => {}}
      />
    );

    await user.click(within(pendingRow('tool_a')).getByRole('button', { name: new RegExp(t.mcp.approve) }));
    await user.click(within(pendingRow('tool_b')).getByRole('button', { name: new RegExp(t.mcp.approve) }));

    // Approving B must not unlock A: rejecting a call whose approval is in flight would mark a
    // running tool as rejected.
    expect(within(pendingRow('tool_a')).getByRole('button', { name: new RegExp(t.mcp.reject) })).toBeDisabled();
    expect(within(pendingRow('tool_b')).getByRole('button', { name: new RegExp(t.mcp.reject) })).toBeDisabled();

    await act(async () => {
      approveA.resolve(record('a', 'running'));
    });
    expect(within(pendingRow('tool_b')).getByRole('button', { name: new RegExp(t.mcp.reject) })).toBeDisabled();
    expect(reject).not.toHaveBeenCalled();
  });

  it('shows an error instead of an unhandled rejection when approval fails', async () => {
    vi.spyOn(api, 'approveMcpCall').mockRejectedValue(new Error('MCP call `a` not found.'));
    const user = userEvent.setup();
    render(<Harness initial={[record('a', 'pending_approval')]} onReady={() => {}} />);

    await user.click(within(pendingRow('tool_a')).getByRole('button', { name: new RegExp(t.mcp.approve) }));

    expect(await screen.findByRole('alert')).toHaveTextContent('MCP call `a` not found.');
    await waitFor(() =>
      expect(within(pendingRow('tool_a')).getByRole('button', { name: new RegExp(t.mcp.approve) })).toBeEnabled()
    );
  });

  it('exposes the MCP server toggle as a switch with its on/off state', () => {
    render(<Harness initial={[]} onReady={() => {}} />);
    expect(screen.getByRole('switch', { name: t.mcp.enabledLabel })).toHaveAttribute(
      'aria-checked',
      'true'
    );
  });
});

describe('McpPage empty audit guidance', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('tells a first-time user how to connect an agent', () => {
    render(
      <McpPage
        config={config}
        records={[]}
        t={t}
        onSaveConfig={vi.fn().mockResolvedValue(undefined)}
        onRecordsChange={vi.fn()}
      />
    );
    const empty = screen.getByTestId('mcp-empty');
    expect(empty).toHaveTextContent(t.mcp.emptyAuditTitle);
    expect(empty).toHaveTextContent(t.mcp.emptyAuditHint);
  });

  it('points at the server toggle when MCP is off', () => {
    render(
      <McpPage
        config={{ ...config, mcp_enabled: false }}
        records={[]}
        t={t}
        onSaveConfig={vi.fn().mockResolvedValue(undefined)}
        onRecordsChange={vi.fn()}
      />
    );
    expect(screen.getByTestId('mcp-empty')).toHaveTextContent(t.mcp.emptyAuditDisabled);
  });
});
