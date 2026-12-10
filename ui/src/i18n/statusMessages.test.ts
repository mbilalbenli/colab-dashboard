import { describe, expect, it } from 'vitest';
import { formatStatusMessage, mentionsRunningVm } from './errorMessages';
import { translations } from './translations';

const t = translations.en;

// Shapes of `ServiceRuntimeState.error_message` produced by src-tauri (watchdog.rs, tunnel.rs).
const RUNNING_SUFFIX =
  ' (Remote VM `colabdash-flux` is still running and consuming CU — click Stop to terminate.)';

describe('formatStatusMessage (backend status text: service errors, Drive, load probes)', () => {
  it.each([
    ['worker failure', 'Remote worker `flux` failed: torchao mismatch' + RUNNING_SUFFIX],
    ['timeout reason', 'Tunnel health check timed out after 30s' + RUNNING_SUFFIX],
    ['auth reason', 'Worker returned 401 Unauthorized' + RUNNING_SUFFIX],
    ['connection refused reason', 'ssh: connection refused by 10.0.0.4' + RUNNING_SUFFIX],
    ['long reason', `Remote worker \`flux\` failed: ${'CUDA out of memory. '.repeat(12)}` + RUNNING_SUFFIX],
  ])('keeps the still-running / CU / Stop warning (%s)', (_label, raw) => {
    const out = formatStatusMessage(raw, t);
    expect(out).toContain('is still running and consuming CU');
    expect(out).toContain('click Stop to terminate');
    expect(mentionsRunningVm(raw)).toBe(true);
  });

  it('keeps the specifics instead of collapsing them into a generic category', () => {
    expect(formatStatusMessage('Drive mount timed out after 90s', t)).toBe('Drive mount timed out after 90s');
    expect(formatStatusMessage('ssh: connect to host 10.0.0.4 port 22: Connection refused', t)).toContain(
      '10.0.0.4'
    );
  });

  it('still strips local paths and credentials', () => {
    const out = formatStatusMessage(
      'Error: mount failed: /' + 'home/alice/.cache/drive Bearer abc.def ya29' + '.SECRETSECRET hf_abcdefghij',
      t
    );
    expect(out).toBe('mount failed: <local-path> Bearer [redacted] [redacted] [redacted]');
  });

  it('hides stack traces and empty values', () => {
    expect(formatStatusMessage('Traceback (most recent call last):\n  File "x.py"', t)).toBe(
      t.errors.generic
    );
    expect(formatStatusMessage('', t)).toBe(t.errors.generic);
    expect(formatStatusMessage(null, t)).toBe(t.errors.generic);
  });

  it('recognises stop-failure and orphan messages as "a VM may still be running"', () => {
    expect(
      mentionsRunningVm(
        'Failed to stop Colab VM `colabdash-flux`: HTTP 503. It may still be running and consuming compute units; retry Stop.'
      )
    ).toBe(true);
    expect(
      mentionsRunningVm(
        'Orphaned Colab VM `colabdash-qwen_vl` (A100) is still running and consuming CU. Start to reattach or Stop to terminate.'
      )
    ).toBe(true);
    expect(mentionsRunningVm('Remote worker `flux` failed: torchao mismatch')).toBe(false);
  });
});
