import { useState, type FormEvent } from 'react';
import { resolveServerBaseUrl } from '../api/client';
import { CopyIcon, KeyIcon, RefreshIcon, TrashIcon } from '../components/Icons';
import { useToast } from '../components/Toast';
import { useAuth } from '../context/AuthContext';
import { copyToClipboard, formatDateTime, maskApiKey } from '../utils/format';

export function ApiKeysPage({ isLoginGate = false }: { isLoginGate?: boolean }) {
  const {
    profiles,
    activeProfile,
    health,
    healthError,
    validating,
    authError,
    scopeReport,
    connect,
    switchProfile,
    removeProfile,
    logout,
    inspectKeyScope,
  } = useAuth();
  const { notify } = useToast();

  const [apiKey, setApiKey] = useState('');
  const [serverUrl, setServerUrl] = useState('');
  const [label, setLabel] = useState('');
  const [showKey, setShowKey] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [probing, setProbing] = useState(false);

  // Interactive CLI command generator state
  const [cliName, setCliName] = useState('admin-web');
  const [cliExpiry, setCliExpiry] = useState('');
  const [cliAuthorOnly, setCliAuthorOnly] = useState(false);
  const [cliDomainOnly, setCliDomainOnly] = useState('');
  const [cliNoOrphan, setCliNoOrphan] = useState(false);

  const sameOriginResolved = resolveServerBaseUrl('');

  const generatedCliCommand = (() => {
    const parts = ['shlink-rs api-key:generate'];
    if (cliName.trim()) parts.push(`--name "${cliName.trim()}"`);
    if (cliExpiry.trim()) parts.push(`--expiration-date "${cliExpiry.trim()}"`);
    if (cliAuthorOnly) parts.push('--author-only');
    if (cliDomainOnly.trim()) parts.push(`--domain-only "${cliDomainOnly.trim()}"`);
    if (cliNoOrphan) parts.push('--no-orphan-visits');
    return parts.join(' ');
  })();

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    setFormError(null);
    if (!apiKey.trim()) {
      setFormError('Please provide your Shlink X-Api-Key.');
      return;
    }
    try {
      await connect({ apiKey, serverUrl, label });
      setApiKey('');
      setLabel('');
      notify('Connected and API key validated.', 'success');
    } catch (err) {
      setFormError(err instanceof Error ? err.message : 'Failed to connect');
    }
  };

  const handleCopy = async (text: string, msg: string) => {
    const ok = await copyToClipboard(text);
    notify(ok ? msg : 'Copy failed', ok ? 'success' : 'error');
  };

  const handleProbe = async () => {
    setProbing(true);
    try {
      await inspectKeyScope(true);
      notify('API key permissions and scope verified.', 'success');
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Scope inspection failed', 'error');
    } finally {
      setProbing(false);
    }
  };

  return (
    <div className={isLoginGate ? 'login-gate-wrap' : 'stack-lg'}>
      {isLoginGate && (
        <div className="login-hero">
          <div className="brand-mark brand-mark-lg">S</div>
          <h1>Connect to Shlink-RS</h1>
          <p className="muted-text">
            Enter a valid Shlink API key to manage short URLs, tags, domains, redirect rules, and
            visit analytics.
          </p>
        </div>
      )}

      <div className="grid-2">
        <section className="card">
          <div className="card-header">
            <div>
              <h2>{activeProfile ? 'Connect / Add Another API Key' : 'API Key Authentication'}</h2>
              <p className="muted-text text-sm">
                Sent via <code>X-Api-Key</code> header and validated against{' '}
                <code>/rest/v3/short-urls?itemsPerPage=1</code> &amp; <code>/rest/v3/visits</code>.
              </p>
            </div>
            <KeyIcon className="muted-icon" />
          </div>

          {(formError || authError) && (
            <div className="alert alert-error mb-3">{formError || authError}</div>
          )}

          <form onSubmit={handleSubmit} className="form-stack">
            <div className="field">
              <label htmlFor="api-key-input">API Key (X-Api-Key) *</label>
              <div className="input-group">
                <input
                  id="api-key-input"
                  type={showKey ? 'text' : 'password'}
                  className="input mono"
                  value={apiKey}
                  onChange={(e) => setApiKey(e.target.value)}
                  placeholder="e.g. 92f7b1e4-..."
                  autoComplete="off"
                />
                <button
                  type="button"
                  className="btn btn-secondary btn-sm"
                  onClick={() => setShowKey((s) => !s)}
                >
                  {showKey ? 'Hide' : 'Show'}
                </button>
              </div>
            </div>

            <div className="field">
              <label htmlFor="server-url-input">Server URL (optional)</label>
              <input
                id="server-url-input"
                type="url"
                className="input"
                value={serverUrl}
                onChange={(e) => setServerUrl(e.target.value)}
                placeholder={`Leave empty for same-origin (${sameOriginResolved || window.location.origin})`}
              />
              <span className="field-hint">
                Default empty string uses the current origin
                {sameOriginResolved ? ` with base path "${sameOriginResolved}"` : ''}.
              </span>
            </div>

            <div className="field">
              <label htmlFor="profile-label-input">Profile Label (optional)</label>
              <input
                id="profile-label-input"
                type="text"
                className="input"
                value={label}
                onChange={(e) => setLabel(e.target.value)}
                placeholder="e.g. Production Admin or Marketing Domain Key"
              />
            </div>

            <div className="form-actions">
              <button type="submit" className="btn btn-primary" disabled={validating}>
                {validating ? 'Validating...' : 'Connect'}
              </button>
              {activeProfile && (
                <button type="button" className="btn btn-secondary" onClick={logout}>
                  Log Out Current Key
                </button>
              )}
            </div>
          </form>
        </section>

        <section className="card">
          <div className="card-header">
            <div>
              <h2>Active Session &amp; Permissions Scope</h2>
              <p className="muted-text text-sm">
                Live health and inferred role permissions for the active key.
              </p>
            </div>
            {activeProfile && (
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => void handleProbe()}
                disabled={probing}
              >
                <RefreshIcon />
                <span>{probing ? 'Probing...' : 'Verify Permissions'}</span>
              </button>
            )}
          </div>

          <div className="kv-list">
            <div className="kv-row">
              <span className="kv-key">Health Endpoint</span>
              <span className="kv-val">
                <span className={`badge ${health?.status === 'pass' ? 'badge-ok' : 'badge-warn'}`}>
                  {health
                    ? `${health.status} · v${health.version}`
                    : healthError || 'Checking...'}
                </span>
              </span>
            </div>

            {activeProfile ? (
              <>
                <div className="kv-row">
                  <span className="kv-key">Active Profile</span>
                  <span className="kv-val">{activeProfile.label}</span>
                </div>
                <div className="kv-row">
                  <span className="kv-key">Key Fingerprint</span>
                  <span className="kv-val mono">{maskApiKey(activeProfile.apiKey)}</span>
                </div>
                <div className="kv-row">
                  <span className="kv-key">Target Server</span>
                  <span className="kv-val mono">
                    {activeProfile.serverUrl || `Same-origin (${sameOriginResolved || '/'})`}
                  </span>
                </div>
                {scopeReport && (
                  <>
                    <div className="kv-row">
                      <span className="kv-key">Inferred Role</span>
                      <span className="kv-val">
                        <span
                          className={`badge ${
                            scopeReport.tagWriteAllowed === false ? 'badge-warn' : 'badge-ok'
                          }`}
                        >
                          {scopeReport.inferredRoleSummary}
                        </span>
                      </span>
                    </div>
                    <div className="kv-row">
                      <span className="kv-key">Accessible Domains</span>
                      <span className="kv-val">
                        {scopeReport.accessibleDomains.length > 0
                          ? scopeReport.accessibleDomains.join(', ')
                          : 'Default domain only'}
                      </span>
                    </div>
                    <div className="kv-row">
                      <span className="kv-key">Orphan Visits</span>
                      <span className="kv-val">
                        {scopeReport.orphanVisitsTotal > 0
                          ? `${scopeReport.orphanVisitsTotal} visible`
                          : '0 visible (empty or NO_ORPHAN_VISITS role)'}
                      </span>
                    </div>
                    <div className="kv-row">
                      <span className="kv-key">Tag Rename / Delete</span>
                      <span className="kv-val">
                        {scopeReport.tagWriteAllowed === null
                          ? 'Click "Verify Permissions" to probe'
                          : scopeReport.tagWriteAllowed
                            ? 'Allowed (Admin)'
                            : 'Forbidden (403 — restricted role)'}
                      </span>
                    </div>
                  </>
                )}
              </>
            ) : (
              <div className="empty-inline">No active API key selected.</div>
            )}
          </div>
        </section>
      </div>

      {profiles.length > 0 && (
        <section className="card">
          <div className="card-header">
            <div>
              <h2>Session Key Profiles</h2>
              <p className="muted-text text-sm">
                Keys stay in memory until logout or reload.
              </p>
            </div>
          </div>
          <div className="table-wrap">
            <table className="table">
              <thead>
                <tr>
                  <th>Label</th>
                  <th>API Key</th>
                  <th>Server</th>
                  <th>Last Validated</th>
                  <th className="text-right">Actions</th>
                </tr>
              </thead>
              <tbody>
                {profiles.map((p) => {
                  const isCurrent = p.id === activeProfile?.id;
                  return (
                    <tr key={p.id} className={isCurrent ? 'row-highlight' : ''}>
                      <td>
                        <strong>{p.label}</strong>{' '}
                        {isCurrent && <span className="badge badge-ok">Active</span>}
                      </td>
                      <td className="mono">{maskApiKey(p.apiKey)}</td>
                      <td className="mono">{p.serverUrl || 'Same-origin'}</td>
                      <td>{formatDateTime(p.lastValidatedAt)}</td>
                      <td className="text-right">
                        <div className="btn-row-end">
                          {!isCurrent && (
                            <button
                              type="button"
                              className="btn btn-primary btn-xs"
                              onClick={() => void switchProfile(p.id)}
                            >
                              Use Key
                            </button>
                          )}
                          <button
                            type="button"
                            className="btn btn-danger-ghost btn-xs"
                            onClick={() => removeProfile(p.id)}
                            title="Forget saved profile"
                          >
                            <TrashIcon />
                          </button>
                        </div>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        </section>
      )}

      <section className="card">
        <div className="card-header">
          <div>
            <h2>CLI API Key Management (Server-Side)</h2>
            <p className="muted-text text-sm">
              Per the official Shlink REST API specification, there are no HTTP{' '}
              <code>/rest/v3/api-keys</code> CRUD endpoints. Keys are created, listed, disabled,
              renamed, and deleted via the <code>shlink-rs</code> CLI on the server host.
            </p>
          </div>
        </div>

        <div className="cli-builder">
          <div className="cli-builder-grid">
            <div className="field">
              <label htmlFor="cli-name">Name (--name)</label>
              <input
                id="cli-name"
                className="input input-sm"
                value={cliName}
                onChange={(e) => setCliName(e.target.value)}
                placeholder="admin-web"
              />
            </div>
            <div className="field">
              <label htmlFor="cli-expiry">Expiration (--expiration-date)</label>
              <input
                id="cli-expiry"
                className="input input-sm"
                value={cliExpiry}
                onChange={(e) => setCliExpiry(e.target.value)}
                placeholder="2027-01-01T00:00:00Z"
              />
            </div>
            <div className="field">
              <label htmlFor="cli-domain">Domain Scope (--domain-only)</label>
              <input
                id="cli-domain"
                className="input input-sm"
                value={cliDomainOnly}
                onChange={(e) => setCliDomainOnly(e.target.value)}
                placeholder="s.example.com"
              />
            </div>
          </div>

          <div className="checkbox-row mt-2">
            <label className="checkbox">
              <input
                type="checkbox"
                checked={cliAuthorOnly}
                onChange={(e) => setCliAuthorOnly(e.target.checked)}
              />
              <span>Author-only (--author-only)</span>
            </label>
            <label className="checkbox">
              <input
                type="checkbox"
                checked={cliNoOrphan}
                onChange={(e) => setCliNoOrphan(e.target.checked)}
              />
              <span>No orphan visits (--no-orphan-visits)</span>
            </label>
          </div>

          <div className="code-copy-box mt-3">
            <code className="mono">{generatedCliCommand}</code>
            <button
              type="button"
              className="btn btn-secondary btn-xs"
              onClick={() => void handleCopy(generatedCliCommand, 'CLI command copied')}
            >
              <CopyIcon />
              <span>Copy</span>
            </button>
          </div>
        </div>

        <div className="cli-ref-grid mt-4">
          {[
            { cmd: 'shlink-rs api-key:list', desc: 'List all API keys, status, expiration, and roles' },
            { cmd: 'shlink-rs api-key:initial <key>', desc: 'Seed an initial key when zero keys exist' },
            { cmd: 'shlink-rs api-key:rename <old> <new>', desc: 'Rename an existing API key' },
            { cmd: 'shlink-rs api-key:disable <name>', desc: 'Disable an API key without deleting it' },
            { cmd: 'shlink-rs api-key:delete <name>', desc: 'Permanently delete an API key' },
          ].map((item) => (
            <div key={item.cmd} className="cli-ref-item">
              <div className="cli-ref-head">
                <code className="mono">{item.cmd}</code>
                <button
                  type="button"
                  className="icon-btn"
                  title="Copy command"
                  onClick={() => void handleCopy(item.cmd, 'Command copied')}
                >
                  <CopyIcon />
                </button>
              </div>
              <div className="muted-text text-xs">{item.desc}</div>
            </div>
          ))}
        </div>
      </section>
    </div>
  );
}
