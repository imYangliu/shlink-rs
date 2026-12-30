import { useCallback, useEffect, useState, type FormEvent } from 'react';
import type { GlobalVisitsResponse, ShortUrl, TagInfo } from '../api/types';
import { CopyIcon, ExternalIcon, PlusIcon, QrIcon, RefreshIcon } from '../components/Icons';
import { QrCodeModal } from '../components/QrCodeModal';
import { useToast } from '../components/Toast';
import { useAuth } from '../context/AuthContext';
import { useRouter } from '../router';
import { copyToClipboard, formatApiError, formatDateTime, formatNumber } from '../utils/format';

export function DashboardPage() {
  const { client, health, refreshHealth } = useAuth();
  const { navigate } = useRouter();
  const { notify } = useToast();

  const [visits, setVisits] = useState<GlobalVisitsResponse['visits'] | null>(null);
  const [recentUrls, setRecentUrls] = useState<ShortUrl[]>([]);
  const [totalUrls, setTotalUrls] = useState<number>(0);
  const [topTags, setTopTags] = useState<TagInfo[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  // Quick shorten form
  const [quickLongUrl, setQuickLongUrl] = useState('');
  const [quickSlug, setQuickSlug] = useState('');
  const [quickTags, setQuickTags] = useState('');
  const [creating, setCreating] = useState(false);
  const [quickResult, setQuickResult] = useState<ShortUrl | null>(null);

  // QR modal
  const [qrTarget, setQrTarget] = useState<ShortUrl | null>(null);

  const loadOverview = useCallback(async () => {
    if (!client) return;
    setLoading(true);
    setError(null);
    try {
      const [visitsRes, urlsRes, tagsRes] = await Promise.all([
        client.getGlobalVisits(),
        client.listShortUrls({ page: 1, itemsPerPage: 6, orderBy: 'dateCreated-DESC' }),
        client.listTagsStats({ itemsPerPage: 8, orderBy: 'visits-DESC' }),
      ]);
      setVisits(visitsRes.visits);
      setRecentUrls(urlsRes.shortUrls.data);
      setTotalUrls(urlsRes.shortUrls.pagination.totalItems);
      setTopTags(tagsRes.tags.data);
      await refreshHealth();
    } catch (err) {
      setError(formatApiError(err));
    } finally {
      setLoading(false);
    }
  }, [client, refreshHealth]);

  useEffect(() => {
    void loadOverview();
  }, [loadOverview]);

  const handleQuickCreate = async (e: FormEvent) => {
    e.preventDefault();
    if (!client || !quickLongUrl.trim()) return;
    setCreating(true);
    try {
      const tags = quickTags
        .split(',')
        .map((t) => t.trim())
        .filter(Boolean);
      const created = await client.createShortUrl({
        longUrl: quickLongUrl.trim(),
        customSlug: quickSlug.trim() || undefined,
        tags: tags.length > 0 ? tags : undefined,
      });
      setQuickResult(created);
      setQuickLongUrl('');
      setQuickSlug('');
      setQuickTags('');
      notify(`Created ${created.shortUrl}`, 'success');
      void loadOverview();
    } catch (err) {
      notify(formatApiError(err), 'error');
    } finally {
      setCreating(false);
    }
  };

  if (!client) return null;

  return (
    <div className="stack-lg">
      <div className="page-head">
        <div>
          <h1>Overview</h1>
          <p className="muted-text text-sm">
            Real-time visit summary, recent short URLs, and quick link creation.
          </p>
        </div>
        <button
          type="button"
          className="btn btn-secondary btn-sm"
          onClick={() => void loadOverview()}
          disabled={loading}
        >
          <RefreshIcon />
          <span>{loading ? 'Refreshing...' : 'Refresh'}</span>
        </button>
      </div>

      {error && <div className="alert alert-error">{error}</div>}

      <div className="kpi-grid">
        <div className="kpi-card">
          <div className="kpi-label">Non-Orphan Visits</div>
          <div className="kpi-value">
            {visits ? formatNumber(visits.nonOrphanVisits.total) : '—'}
          </div>
          {visits && (
            <div className="kpi-sub">
              {formatNumber(visits.nonOrphanVisits.nonBots)} human ·{' '}
              {formatNumber(visits.nonOrphanVisits.bots)} bots
            </div>
          )}
        </div>

        <div className="kpi-card">
          <div className="kpi-label">Orphan Visits</div>
          <div className="kpi-value">
            {visits ? formatNumber(visits.orphanVisits.total) : '—'}
          </div>
          {visits && (
            <div className="kpi-sub">
              {formatNumber(visits.orphanVisits.nonBots)} human ·{' '}
              {formatNumber(visits.orphanVisits.bots)} bots
            </div>
          )}
        </div>

        <div className="kpi-card">
          <div className="kpi-label">Total Short URLs</div>
          <div className="kpi-value">{formatNumber(totalUrls)}</div>
          <div className="kpi-sub">
            <button
              type="button"
              className="link-btn"
              onClick={() => navigate('/short-urls')}
            >
              Manage all short URLs →
            </button>
          </div>
        </div>

        <div className="kpi-card">
          <div className="kpi-label">Server Health</div>
          <div className="kpi-value">
            <span className={`badge ${health?.status === 'pass' ? 'badge-ok' : 'badge-warn'}`}>
              {health?.status?.toUpperCase() ?? 'UNKNOWN'}
            </span>
          </div>
          <div className="kpi-sub">
            Version {health?.version ?? '—'} ·{' '}
            <button type="button" className="link-btn" onClick={() => navigate('/server')}>
              Server info →
            </button>
          </div>
        </div>
      </div>

      <section className="card">
        <div className="card-header">
          <div>
            <h2>Quick Shorten URL</h2>
            <p className="muted-text text-sm">Create a short link in one step.</p>
          </div>
        </div>
        <form onSubmit={handleQuickCreate} className="quick-form">
          <input
            type="url"
            className="input quick-url-input"
            placeholder="https://example.com/your/long/url"
            value={quickLongUrl}
            onChange={(e) => setQuickLongUrl(e.target.value)}
            required
          />
          <input
            type="text"
            className="input"
            placeholder="Custom slug (optional)"
            value={quickSlug}
            onChange={(e) => setQuickSlug(e.target.value)}
          />
          <input
            type="text"
            className="input"
            placeholder="Tags (comma-separated)"
            value={quickTags}
            onChange={(e) => setQuickTags(e.target.value)}
          />
          <button type="submit" className="btn btn-primary" disabled={creating}>
            <PlusIcon />
            <span>{creating ? 'Shortening...' : 'Shorten'}</span>
          </button>
        </form>

        {quickResult && (
          <div className="quick-result mt-3">
            <span>
              Created:{' '}
              <a href={quickResult.shortUrl} target="_blank" rel="noreferrer" className="mono">
                {quickResult.shortUrl}
              </a>
            </span>
            <div className="btn-row">
              <button
                type="button"
                className="btn btn-secondary btn-xs"
                onClick={() =>
                  void copyToClipboard(quickResult.shortUrl).then((ok) =>
                    notify(ok ? 'Short URL copied' : 'Copy failed', ok ? 'success' : 'error'),
                  )
                }
              >
                <CopyIcon />
                <span>Copy</span>
              </button>
              <button
                type="button"
                className="btn btn-secondary btn-xs"
                onClick={() => setQrTarget(quickResult)}
              >
                <QrIcon />
                <span>QR</span>
              </button>
            </div>
          </div>
        )}
      </section>

      <div className="grid-overview-bottom">
        <section className="card">
          <div className="card-header">
            <h2>Recent Short URLs</h2>
            <button
              type="button"
              className="btn btn-secondary btn-xs"
              onClick={() => navigate('/short-urls')}
            >
              View All
            </button>
          </div>
          {recentUrls.length === 0 ? (
            <div className="empty-inline">
              {loading ? 'Loading short URLs...' : 'No short URLs created yet.'}
            </div>
          ) : (
            <div className="table-wrap">
              <table className="table">
                <thead>
                  <tr>
                    <th>Short URL</th>
                    <th>Destination</th>
                    <th className="text-right">Visits</th>
                    <th>Created</th>
                    <th className="text-right">Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {recentUrls.map((item) => (
                    <tr key={`${item.domain ?? 'default'}-${item.shortCode}`}>
                      <td>
                        <div className="mono font-medium">{item.shortCode}</div>
                        <div className="muted-text text-xs">
                          {item.domain ?? 'Default domain'}
                        </div>
                      </td>
                      <td className="url-cell">
                        <div className="truncate" title={item.longUrl}>
                          {item.title || item.longUrl}
                        </div>
                        {item.title && (
                          <div className="muted-text text-xs truncate">{item.longUrl}</div>
                        )}
                      </td>
                      <td className="text-right">
                        <button
                          type="button"
                          className="link-btn mono"
                          onClick={() =>
                            navigate(
                              `/visits?shortCode=${encodeURIComponent(item.shortCode)}${
                                item.domain ? `&domain=${encodeURIComponent(item.domain)}` : ''
                              }`,
                            )
                          }
                        >
                          {formatNumber(item.visitsSummary.total)}
                        </button>
                      </td>
                      <td className="text-xs muted-text">{formatDateTime(item.dateCreated)}</td>
                      <td className="text-right">
                        <div className="btn-row-end">
                          <button
                            type="button"
                            className="icon-btn"
                            title="Copy short URL"
                            onClick={() =>
                              void copyToClipboard(item.shortUrl).then((ok) =>
                                notify(ok ? 'Copied short URL' : 'Copy failed', ok ? 'success' : 'error'),
                              )
                            }
                          >
                            <CopyIcon />
                          </button>
                          <button
                            type="button"
                            className="icon-btn"
                            title="Preview QR code"
                            onClick={() => setQrTarget(item)}
                          >
                            <QrIcon />
                          </button>
                          <a
                            href={item.shortUrl}
                            target="_blank"
                            rel="noreferrer"
                            className="icon-btn"
                            title="Open short URL"
                          >
                            <ExternalIcon />
                          </a>
                        </div>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </section>

        <section className="card">
          <div className="card-header">
            <h2>Top Tags</h2>
            <button
              type="button"
              className="btn btn-secondary btn-xs"
              onClick={() => navigate('/tags')}
            >
              Manage Tags
            </button>
          </div>
          {topTags.length === 0 ? (
            <div className="empty-inline">{loading ? 'Loading tags...' : 'No tags yet.'}</div>
          ) : (
            <div className="stack-sm">
              {topTags.map((t) => (
                <div key={t.tag} className="tag-stat-row">
                  <button
                    type="button"
                    className="tag-chip clickable"
                    onClick={() => navigate(`/short-urls?tag=${encodeURIComponent(t.tag)}`)}
                  >
                    {t.tag}
                  </button>
                  <div className="muted-text text-xs">
                    {formatNumber(t.shortUrlsCount)} URLs · {formatNumber(t.visitsSummary.total)} visits
                  </div>
                </div>
              ))}
            </div>
          )}
        </section>
      </div>

      <QrCodeModal
        open={Boolean(qrTarget)}
        client={client}
        shortUrl={qrTarget}
        onClose={() => setQrTarget(null)}
      />
    </div>
  );
}
