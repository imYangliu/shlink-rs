import { ShlinkApiError } from '../api/client';

export function formatNumber(n: number): string {
  return new Intl.NumberFormat().format(n);
}

export function formatDateTime(iso: string | null | undefined): string {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return new Intl.DateTimeFormat(undefined, {
    year: 'numeric',
    month: 'short',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
  }).format(d);
}

export function isoToLocalInputValue(iso: string | null | undefined): string {
  if (!iso) return '';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  const pad = (v: number) => String(v).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

export function localInputValueToIso(value: string): string | null {
  const trimmed = value.trim();
  if (!trimmed) return null;
  const d = new Date(trimmed);
  if (Number.isNaN(d.getTime())) return null;
  return d.toISOString();
}

export function maskApiKey(key: string): string {
  if (key.length <= 10) return '••••••••';
  return `${key.slice(0, 6)}••••${key.slice(-4)}`;
}

export async function copyToClipboard(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard && window.isSecureContext) {
      await navigator.clipboard.writeText(text);
      return true;
    }
    const ta = document.createElement('textarea');
    ta.value = text;
    ta.style.position = 'fixed';
    ta.style.opacity = '0';
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand('copy');
    document.body.removeChild(ta);
    return ok;
  } catch {
    return false;
  }
}

export function formatApiError(err: unknown): string {
  if (err instanceof ShlinkApiError) {
    const { problem } = err;
    if (err.errorCode === 'invalid-short-url-deletion' && problem.threshold !== undefined) {
      return `Cannot delete "${problem.shortCode ?? ''}": visits exceed threshold (${problem.threshold}). Use CLI \`shlink-rs short-url:delete -i\` to force delete.`;
    }
    if (err.errorCode === 'invalid-data' && problem.invalidElements?.length) {
      return `${problem.detail || 'Invalid data'} (fields: ${problem.invalidElements.join(', ')})`;
    }
    if (err.errorCode === 'non-unique-slug') {
      return `Custom slug "${problem.customSlug ?? ''}" is already in use${problem.domain ? ` on domain ${problem.domain}` : ''}.`;
    }
    if (err.errorCode === 'forbidden-tag-operation') {
      return 'Your API key does not have permission to rename or delete tags.';
    }
    return problem.detail || problem.title || err.message;
  }
  return err instanceof Error ? err.message : String(err);
}
