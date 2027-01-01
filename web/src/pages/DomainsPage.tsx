import { useCallback, useEffect, useState, type FormEvent } from 'react';
import type { DomainItem, NotFoundRedirects } from '../api/types';
import { ChartIcon, EditIcon, LinkIcon, RefreshIcon } from '../components/Icons';
import { Modal } from '../components/Modal';
import { useToast } from '../components/Toast';
import { useAuth } from '../context/AuthContext';
import { useRouter } from '../router';
import { formatApiError } from '../utils/format';

export function DomainsPage() {
  const { client } = useAuth();
  const { navigate } = useRouter();
  const { notify } = useToast();

  const [domains, setDomains] = useState<DomainItem[]>([]);
  const [defaultRedirects, setDefaultRedirects] = useState<NotFoundRedirects | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const [editingDomain, setEditingDomain] = useState<DomainItem | null>(null);
  const [baseUrlRedirect, setBaseUrlRedirect] = useState('');
  const [regular404Redirect, setRegular404Redirect] = useState('');
  const [invalidShortUrlRedirect, setInvalidShortUrlRedirect] = useState('');
  const [saving, setSaving] = useState(false);
  const [modalError, setModalError] = useState<string | null>(null);

  const loadDomains = useCallback(async () => {
    if (!client) return;
    setLoading(true);
    setError(null);
    try {
      const res = await client.listDomains();
      setDomains(res.domains.data);
      setDefaultRedirects(res.domains.defaultRedirects ?? null);
    } catch (err) {
      setError(formatApiError(err));
    } finally {
      setLoading(false);
    }
  }, [client]);

  useEffect(() => {
    void loadDomains();
  }, [loadDomains]);

  const openEditor = (item: DomainItem) => {
    setModalError(null);
    setEditingDomain(item);
    setBaseUrlRedirect(item.redirects.baseUrlRedirect ?? '');
    setRegular404Redirect(item.redirects.regular404Redirect ?? '');
    setInvalidShortUrlRedirect(item.redirects.invalidShortUrlRedirect ?? '');
  };

  const handleSave = async (e: FormEvent) => {
    e.preventDefault();
    if (!client || !editingDomain) return;
    setSaving(true);
    setModalError(null);
    try {
      await client.setDomainRedirects({
        domain: editingDomain.domain,
        baseUrlRedirect: baseUrlRedirect.trim() ? baseUrlRedirect.trim() : null,
        regular404Redirect: regular404Redirect.trim() ? regular404Redirect.trim() : null,
        invalidShortUrlRedirect: invalidShortUrlRedirect.trim()
          ? invalidShortUrlRedirect.trim()
          : null,
      });
      notify(`Updated redirects for ${editingDomain.domain}`, 'success');
      setEditingDomain(null);
      void loadDomains();
    } catch (err) {
      setModalError(formatApiError(err));
    } finally {
      setSaving(false);
    }
  };

  if (!client) return null;

  return (
    <div className="stack-lg">
      <div className="page-head">
        <div>
          <h1>Domains &amp; Not-Found Redirects</h1>
          <p className="muted-text text-sm">
            Manage domains used by short URLs, configure per-domain 404/base redirects, and inspect
            domain traffic.
          </p>
        </div>
        <button
          type="button"
          className="btn btn-secondary btn-sm"
          onClick={() => void loadDomains()}
          disabled={loading}
        >
          <RefreshIcon />
          <span>Refresh</span>
        </button>
      </div>

      {defaultRedirects && (
        <section className="card">
          <div className="card-header">
            <div>
              <h2>Instance Default Redirects</h2>
              <p className="muted-text text-sm">
                Applied when a domain does not override a specific not-found redirect.
              </p>
            </div>
          </div>
          <div className="grid-3">
            <div className="mini-stat">
              <div className="muted-text text-xs">Base URL Redirect</div>
              <div className="mono text-sm truncate">
                {defaultRedirects.baseUrlRedirect || 'None'}
              </div>
            </div>
            <div className="mini-stat">
              <div className="muted-text text-xs">Regular 404 Redirect</div>
              <div className="mono text-sm truncate">
                {defaultRedirects.regular404Redirect || 'None'}
              </div>
            </div>
            <div className="mini-stat">
              <div className="muted-text text-xs">Invalid Short URL Redirect</div>
              <div className="mono text-sm truncate">
                {defaultRedirects.invalidShortUrlRedirect || 'None'}
              </div>
            </div>
          </div>
        </section>
      )}

      {error && <div className="alert alert-error">{error}</div>}

      <section className="card card-flush">
        {domains.length === 0 ? (
          <div className="empty-state-box">
            <p className="muted-text">{loading ? 'Loading domains...' : 'No domains found.'}</p>
          </div>
        ) : (
          <div className="table-wrap">
            <table className="table">
              <thead>
                <tr>
                  <th>Domain</th>
                  <th>Base URL Redirect</th>
                  <th>Regular 404 Redirect</th>
                  <th>Invalid Short URL Redirect</th>
                  <th className="text-right">Actions</th>
                </tr>
              </thead>
              <tbody>
                {domains.map((item) => (
                  <tr key={item.domain}>
                    <td>
                      <div className="mono font-medium">{item.domain}</div>
                      {item.isDefault && <span className="badge badge-ok">Default</span>}
                    </td>
                    <td className="mono text-xs url-cell">
                      {item.redirects.baseUrlRedirect || <span className="muted-text">Default / None</span>}
                    </td>
                    <td className="mono text-xs url-cell">
                      {item.redirects.regular404Redirect || <span className="muted-text">Default / None</span>}
                    </td>
                    <td className="mono text-xs url-cell">
                      {item.redirects.invalidShortUrlRedirect || (
                        <span className="muted-text">Default / None</span>
                      )}
                    </td>
                    <td className="text-right">
                      <div className="btn-row-end">
                        <button
                          type="button"
                          className="icon-btn"
                          title="Filter short URLs by domain"
                          onClick={() =>
                            navigate(
                              `/short-urls?domain=${encodeURIComponent(
                                item.isDefault ? 'DEFAULT' : item.domain,
                              )}`,
                            )
                          }
                        >
                          <LinkIcon />
                        </button>
                        <button
                          type="button"
                          className="icon-btn"
                          title="View domain visits"
                          onClick={() =>
                            navigate(
                              `/visits?domain=${encodeURIComponent(
                                item.isDefault ? 'DEFAULT' : item.domain,
                              )}`,
                            )
                          }
                        >
                          <ChartIcon />
                        </button>
                        <button
                          type="button"
                          className="icon-btn"
                          title="Configure redirects"
                          onClick={() => openEditor(item)}
                        >
                          <EditIcon />
                        </button>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>

      <Modal
        open={Boolean(editingDomain)}
        onClose={() => setEditingDomain(null)}
        size="lg"
        title={`Configure Redirects · ${editingDomain?.domain ?? ''}`}
        subtitle="Leave any field empty to clear the domain override and fall back to default behavior."
        footer={
          <>
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => setEditingDomain(null)}
              disabled={saving}
            >
              Cancel
            </button>
            <button
              type="submit"
              form="domain-redirects-form"
              className="btn btn-primary"
              disabled={saving}
            >
              {saving ? 'Saving...' : 'Save Redirects'}
            </button>
          </>
        }
      >
        <form id="domain-redirects-form" onSubmit={handleSave} className="form-stack">
          {modalError && <div className="alert alert-error">{modalError}</div>}

          <div className="field">
            <label htmlFor="dom-base">Base URL Redirect (GET /)</label>
            <input
              id="dom-base"
              type="url"
              className="input"
              value={baseUrlRedirect}
              onChange={(e) => setBaseUrlRedirect(e.target.value)}
              placeholder="https://example.com"
            />
          </div>

          <div className="field">
            <label htmlFor="dom-404">Regular 404 Redirect</label>
            <input
              id="dom-404"
              type="url"
              className="input"
              value={regular404Redirect}
              onChange={(e) => setRegular404Redirect(e.target.value)}
              placeholder="https://example.com/not-found"
            />
          </div>

          <div className="field">
            <label htmlFor="dom-invalid">Invalid Short URL Redirect</label>
            <input
              id="dom-invalid"
              type="url"
              className="input"
              value={invalidShortUrlRedirect}
              onChange={(e) => setInvalidShortUrlRedirect(e.target.value)}
              placeholder="https://example.com/expired"
            />
          </div>

          <p className="muted-text text-xs">
            Supports <code>{'{DOMAIN}'}</code> and <code>{'{ORIGINAL_PATH}'}</code> placeholders.
          </p>
        </form>
      </Modal>
    </div>
  );
}
