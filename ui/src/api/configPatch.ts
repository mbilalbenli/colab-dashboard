import type { AppConfig, ServiceConfig, ServiceId } from '../types/api';

/**
 * Partial config update sent to the backend's `update_config` command: only the top-level fields
 * to change. `services` is merged per service and per field, and `null` clears an optional field.
 */
export type ConfigPatch = Partial<Omit<AppConfig, 'services'>> & {
  services?: Partial<Record<ServiceId, Partial<ServiceConfig>>>;
};

function deepEqual(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (typeof a !== 'object' || typeof b !== 'object' || a === null || b === null) return false;
  if (Array.isArray(a) !== Array.isArray(b)) return false;
  if (Array.isArray(a) && Array.isArray(b)) {
    return a.length === b.length && a.every((v, i) => deepEqual(v, b[i]));
  }
  const ao = a as Record<string, unknown>;
  const bo = b as Record<string, unknown>;
  const keys = new Set([...Object.keys(ao), ...Object.keys(bo)]);
  for (const k of keys) {
    if (!deepEqual(ao[k], bo[k])) return false;
  }
  return true;
}

/**
 * Fields of `next` that differ from `base`, the copy the edit started from. Fields the user did
 * not touch are left out, so saving cannot overwrite values another writer (MCP tools, tour
 * progress) stored meanwhile. Fields missing from `next` are never sent.
 */
export function diffConfig(base: AppConfig, next: AppConfig): ConfigPatch {
  const patch: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(next)) {
    if (value === undefined) continue;
    const prev = (base as unknown as Record<string, unknown>)[key];
    if (key === 'services') {
      const services: Record<string, Record<string, unknown>> = {};
      const prevServices = (prev ?? {}) as Record<string, Record<string, unknown> | undefined>;
      for (const [sid, svc] of Object.entries(value as Record<string, Record<string, unknown>>)) {
        const prevSvc = prevServices[sid] ?? {};
        const fields: Record<string, unknown> = {};
        for (const [field, fieldValue] of Object.entries(svc ?? {})) {
          if (fieldValue !== undefined && !deepEqual(prevSvc[field], fieldValue)) {
            fields[field] = fieldValue;
          }
        }
        if (Object.keys(fields).length > 0) services[sid] = fields;
      }
      if (Object.keys(services).length > 0) patch.services = services;
    } else if (!deepEqual(prev, value)) {
      patch[key] = value;
    }
  }
  return patch as ConfigPatch;
}

/** Applies `patch` to a copy of `config` with the backend's merge rules (used by mocks). */
export function applyConfigPatch(config: AppConfig, patch: ConfigPatch): AppConfig {
  const next = structuredClone(config);
  const { services, ...rest } = structuredClone(patch);
  Object.assign(next, rest);
  if (services) {
    for (const [sid, fields] of Object.entries(services) as [ServiceId, Partial<ServiceConfig>][]) {
      next.services[sid] = { ...next.services[sid], ...fields };
    }
  }
  return next;
}
