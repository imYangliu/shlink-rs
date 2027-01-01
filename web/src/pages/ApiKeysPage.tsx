import { useState, type FormEvent } from 'react';
import { resolveServerBaseUrl } from '../api/client';
import {
  BrandLogoIcon,
  ChevronDownIcon,
  CopyIcon,
  KeyIcon,
  RefreshIcon,
  TerminalIcon,
  TrashIcon,
} from '../components/Icons';
import { useToast } from '../components/Toast';
import { useAuth } from '../context/AuthContext';
import { useRouter } from '../router';
import { copyToClipboard, formatDateTime, maskApiKey } from '../utils/format';

export function ApiKeysPage({ isLoginGate = false }: { isLoginGate?: boolean }) {
  const { adminBase } = useRouter();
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
  const [showCliHelp, setShowCliHelp] = useState(false);

  // Interactive CLI command generator state
  const [cliName, setCliName] = useState('admin-web');
  const [cliKey, setCliKey] = useState('');
  const [cliKeyHash, setCliKeyHash] = useState('');
  const [cliExpiry, setCliExpiry] = useState('');
  const [cliAuthorOnly, setCliAuthorOnly] = useState(false);
  const [cliDomainOnly, setCliDomainOnly] = useState('');
  const [cliNoOrphan, setCliNoOrphan] = useState(false);

  const sameOriginResolved = resolveServerBaseUrl('');
  const isStandaloneRemoteHint = adminBase === '' && Boolean(healthError);

  const generatedCliCommand = (() => {
    const parts = ['shlink-rs api-key:generate'];
    if (cliName.trim()) parts.push(`--name "${cliName.trim()}"`);
    if (cliKeyHash.trim()) {
      parts.push(`--key-hash "${cliKeyHash.trim()}"`);
    } else if (cliKey.trim()) {
      parts.push(`--key "${cliKey.trim()}"`);
    }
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

  if (isLoginGate) {
    return (
      <div className="login-gate-shell">
        <div className="login-hero">
          <div className="brand-mark brand-mark-lg">
            <BrandLogoIcon width={20} height={20} />
          </div>
          <h1>Connect to Shlink-RS</h1>
          <p className="muted-text text-sm">
            Sign in with your <code>X-Api-Key</code> to manage links, rules, domains, and visits.
          </p>
        </div>

        <section className="login-card">
          {isStandaloneRemoteHint && (
            <div className="standalone-banner mb-3">
              Running in <strong>standalone mode</strong>. Enter your Shlink server URL below (e.g.{' '}
              <code>https://yli.li</code>) along with your API key.
            </div>
          )}

          {(formError || authError) && (
            <div className="alert alert-error mb-3">{formError || authError}</div>
          )}

          <form onSubmit={handleSubmit} className="form-stack">
            {(isStandaloneRemoteHint || serverUrl) && (
              <div className="field">
                <label htmlFor="server-url-input">Server URL</label>
                <input
                  id="server-url-input"
                  type="url"
                  className="input"
                  value={serverUrl}
                  onChange={(e) => setServerUrl(e.target.value)}
                  placeholder="https://s.example.com"
                  autoComplete="url"
                />
              </div>
            )}

            <div className="field">
              <label htmlFor="api-key-input">API Key</label>
              <div className="input-group">
                <input
                  id="api-key-input"
                  type={showKey ? 'text' : 'password'}
                  className="input mono"
                  value={apiKey}
                  onChange={(e) => setApiKey(e.target.value)}
                  placeholder="Paste your X-Api-Key"
                  autoComplete="off"
                  autoFocus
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

            {!isStandaloneRemoteHint && !serverUrl && (
              <div className="field">
                <label htmlFor="server-url-input">Server URL (optional)</label>
                <input
                  id="server-url-input"
                  type="url"
                  className="input"
                  value={serverUrl}
                  onChange={(e) => setServerUrl(e.target.value)}
                  placeholder={`Same-origin (${sameOriginResolved || window.location.origin})`}
                />
              </div>
            )}

            <div className="field">
              <label htmlFor="profile-label-input">Session Label (optional)</label>
              <input
                id="profile-label-input"
                type="text"
                className="input"
                value={label}
                onChange={(e) => setLabel(e.target.value)}
                placeholder="Production Admin"
              />
            </div>

            <button type="submit" className="btn btn-primary btn-block" disabled={validating}>
              {validating ? 'Validating...' : 'Connect'}
            </button>
          </form>

          <p className="muted-text text-xs mt-3" style={{ textAlign: 'center' }}>
            Keys remain strictly in memory and are never written to <code>localStorage</code>.
          </p>
        </section>

        <div>
          <button
            type="button"
            className="disclosure-btn"
            aria-expanded={showCliHelp}
            onClick={() => setShowCliHelp((v) => !v)}
          >
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: '0.45rem' }}>
              <TerminalIcon width={14} height={14} />
              Need an API key? Generate via CLI
            </span>
            <ChevronDownIcon
              width={14}
              height={14}
              className={`disclosure-chevron ${showCliHelp ? 'open' : ''}`}
            />
          </button>

          {showCliHelp && (
            <div className="cli-builder mt-2">
              <div className="code-copy-box">
                <code className="mono">{generatedCliCommand}</code>
                <button
                  type="button"
                  className="btn btn-secondary btn-xs"
                  onClick={() => void handleCopy(generatedCliCommand, 'CLI command copied')}
                >
                  <CopyIcon width={13} height={13} />
                  <span>Copy</span>
                </button>
              </div>
              <p className="muted-text text-xs mt-2">
                Run this command on your Shlink-RS server host or inside the container using{' '}
                <code>docker exec</code>.
              </p>
            </div>
          )}
        </div>
      </div>
    );
  }

  return (
    <div className="stack-lg">
      <div className="page-head">
        <div>
          <h1>API Keys &amp; Auth</h1>
          <p className="muted-text text-sm">
            Manage in-memory session keys, verify permissions, and build server CLI commands.
          </p>
        </div>
      </div>

      <div className="grid-2">
        <section className="card">
          <div className="card-header">
            <div>
              <h2>{activeProfile ? 'Connect Another API Key' : 'API Key Authentication'}</h2>
              <p className="muted-text text-sm">
                Sent via <code>X-Api-Key</code> and validated concurrently against REST v3.
              </p>
            </div>
            <KeyIcon className="muted-icon" />
          </div>

          {isStandaloneRemoteHint && (
            <div className="standalone-banner mb-3">
              No local <code>/rest/health</code> detected at this origin. Provide the remote{' '}
              <strong>Server URL</strong> (e.g. <code>https://yli.li</code>) to connect cross-origin.
            </div>
          )}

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
                placeholder={`Same-origin (${sameOriginResolved || window.location.origin})`}
              />
            </div>

            <div className="field">
              <label htmlFor="profile-label-input">Profile Label (optional)</label>
              <input
                id="profile-label-input"
                type="text"
                className="input"
                value={label}
                onChange={(e) => setLabel(e.target.value)}
                placeholder="Production Admin"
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
              <h2>Session Scope &amp; Diagnostics</h2>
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
                <RefreshIcon width={14} height={14} />
                <span>{probing ? 'Probing...' : 'Verify'}</span>
              </button>
            )}
          </div>

          <div className="kv-list">
            <div className="kv-row">
              <span className="kv-key">Health Endpoint</span>
              <span className="kv-val">
                <span className={`badge ${health?.status === 'pass' ? 'badge-ok' : 'badge-warn'}`}>
                  {health ? `${health.status} · v${health.version}` : healthError || 'Checking...'}
                </span>
              </span>
            </div>

            {activeProfile ? (
              <>
                <div className="kv-row">
                  <span className="kv-key">Active Profile</span>
                  <span className="kv-val font-medium">{activeProfile.label}</span>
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
                      <span className="kv-val mono">
                        {scopeReport.accessibleDomains.length > 0
                          ? scopeReport.accessibleDomains.join(', ')
                          : 'Default domain only'}
                      </span>
                    </div>
                    <div className="kv-row">
                      <span className="kv-key">Orphan Visits</span>
                      <span className="kv-val tabular">
                        {scopeReport.orphanVisitsTotal > 0
                          ? `${scopeReport.orphanVisitsTotal.toLocaleString()} visible`
                          : '0 visible'}
                      </span>
                    </div>
                    <div className="kv-row">
                      <span className="kv-key">Tag Rename / Delete</span>
                      <span className="kv-val">
                        {scopeReport.tagWriteAllowed === null
                          ? 'Click Verify to probe'
                          : scopeReport.tagWriteAllowed
                            ? 'Allowed (Admin)'
                            : 'Forbidden (403)'}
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
        <section className="card card-flush">
          <div className="card-header" style={{ padding: '1rem 1.25rem', marginBottom: 0 }}>
            <div>
              <h2>In-Memory Key Profiles</h2>
              <p className="muted-text text-sm">
                Cleared automatically on logout or page reload.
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
                        <span className="font-medium">{p.label}</span>{' '}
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
                            className="icon-btn icon-btn-danger"
                            onClick={() => removeProfile(p.id)}
                            title="Forget profile"
                          >
                            <TrashIcon width={14} height={14} />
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
            <h2>CLI Key Builder &amp; Reference</h2>
            <p className="muted-text text-sm">
              Generate keys with optional explicit plaintext (<code>--key</code>) or pre-hashed
              SHA-256 (<code>--key-hash</code>) directly on the server.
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
            <div className="field">
              <label htmlFor="cli-key">Explicit Key (--key)</label>
              <input
                id="cli-key"
                className="input input-sm mono"
                value={cliKey}
                onChange={(e) => setCliKey(e.target.value)}
                placeholder="Optional custom secret"
                disabled={Boolean(cliKeyHash.trim())}
              />
            </div>
            <div className="field">
              <label htmlFor="cli-key-hash">SHA-256 Hash (--key-hash)</label>
              <input
                id="cli-key-hash"
                className="input input-sm mono"
                value={cliKeyHash}
                onChange={(e) => setCliKeyHash(e.target.value)}
                placeholder="Optional 64-hex hash"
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
              <CopyIcon width={13} height={13} />
              <span>Copy</span>
            </button>
          </div>
        </div>

        <div className="cli-ref-grid mt-3">
          {[
            { cmd: 'shlink-rs api-key:list', desc: 'List API keys, status, expiry, and roles' },
            { cmd: 'shlink-rs api-key:initial <key>', desc: 'Seed an initial key on empty DB' },
            { cmd: 'shlink-rs api-key:rename <old> <new>', desc: 'Rename an existing API key' },
            { cmd: 'shlink-rs api-key:disable <name>', desc: 'Disable a key without deleting' },
            { cmd: 'shlink-rs api-key:delete <name>', desc: 'Permanently delete an API key' },
            {
              cmd: 'shlink-rs short-url:import shlink --url <url> --api-key <key>',
              desc: 'Stream migrate from a live Shlink server',
            },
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
                  <CopyIcon width={13} height={13} />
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
