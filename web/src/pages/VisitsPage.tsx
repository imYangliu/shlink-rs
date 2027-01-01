import { useCallback, useEffect, useMemo, useState, useTransition } from 'react';
import type {
  OrphanVisit,
  OrphanVisitType,
  Pagination,
  Visit,
  VisitsQueryParams,
} from '../api/types';
import { RefreshIcon, TrashIcon } from '../components/Icons';
import { Modal } from '../components/Modal';
import { PaginationBar } from '../components/PaginationBar';
import { useToast } from '../components/Toast';
import { useAuth } from '../context/AuthContext';
import { useRouter } from '../router';
import {
  formatApiError,
  formatDateTime,
  formatNumber,
  localInputValueToIso,
} from '../utils/format';

type VisitScope = 'non-orphan' | 'orphan' | 'short-url' | 'tag' | 'domain';

function isOrphanVisit(v: Visit | OrphanVisit): v is OrphanVisit {
  return 'type' in v;
}

function extractPathLabel(rawUrl: string | null | undefined): string {
  if (!rawUrl) return '/';
  try {
    const parsed = new URL(rawUrl);
    return parsed.pathname || '/';
  } catch {
    return rawUrl;
  }
}

export function VisitsPage() {
  const { client } = useAuth();
  const { query, navigate } = useRouter();
  const { notify } = useToast();
  const [, startTransition] = useTransition();

  const qShortCode = query.get('shortCode') ?? '';
  const qTag = query.get('tag') ?? '';
  const qDomain = query.get('domain') ?? '';
  const qTab = query.get('tab') ?? '';

  const derivedScope: VisitScope = qShortCode
    ? 'short-url'
    : qTag
      ? 'tag'
      : qDomain && qTab !== 'orphan' && qTab !== 'non-orphan'
        ? 'domain'
        : qTab === 'orphan'
          ? 'orphan'
          : 'non-orphan';

  const [scope, setScope] = useState<VisitScope>(derivedScope);
  const [shortCodeInput, setShortCodeInput] = useState(qShortCode);
  const [tagInput, setTagInput] = useState(qTag);
  const [domainInput, setDomainInput] = useState(qDomain);
  const [orphanType, setOrphanType] = useState<OrphanVisitType | ''>('');
  const [excludeBots, setExcludeBots] = useState(false);
  const [startDate, setStartDate] = useState('');
  const [endDate, setEndDate] = useState('');
  const [page, setPage] = useState(1);
  const [itemsPerPage, setItemsPerPage] = useState(25);

  const [visits, setVisits] = useState<(Visit | OrphanVisit)[]>([]);
  const [pagination, setPagination] = useState<Pagination | null>(null);
  const [availableDomains, setAvailableDomains] = useState<string[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const [confirmClearOpen, setConfirmClearOpen] = useState(false);
  const [clearing, setClearing] = useState(false);

  useEffect(() => {
    setScope(derivedScope);
    setShortCodeInput(qShortCode);
    setTagInput(qTag);
    setDomainInput(qDomain);
    setPage(1);
  }, [derivedScope, qShortCode, qTag, qDomain]);

  useEffect(() => {
    if (!client) return;
    client
      .listDomains()
      .then((res) => setAvailableDomains(res.domains.data.map((d) => d.domain)))
      .catch(() => {});
  }, [client]);

  const loadVisits = useCallback(async () => {
    if (!client) return;
    if (scope === 'short-url' && !shortCodeInput.trim()) {
      setVisits([]);
      setPagination(null);
      setLoading(false);
      return;
    }
    if (scope === 'tag' && !tagInput.trim()) {
      setVisits([]);
      setPagination(null);
      setLoading(false);
      return;
    }
    if (scope === 'domain' && !domainInput.trim()) {
      setVisits([]);
      setPagination(null);
      setLoading(false);
      return;
    }

    setLoading(true);
    setError(null);
    try {
      const params: VisitsQueryParams = {
        page,
        itemsPerPage,
        excludeBots,
        startDate: localInputValueToIso(startDate) ?? undefined,
        endDate: localInputValueToIso(endDate) ?? undefined,
      };

      let result: { visits: { data: (Visit | OrphanVisit)[]; pagination: Pagination } };
      if (scope === 'orphan') {
        if (domainInput.trim()) params.domain = domainInput.trim();
        if (orphanType) params.type = orphanType;
        result = await client.getOrphanVisits(params);
      } else if (scope === 'short-url') {
        if (domainInput.trim()) params.domain = domainInput.trim();
        result = await client.getShortUrlVisits(shortCodeInput.trim(), params);
      } else if (scope === 'tag') {
        if (domainInput.trim()) params.domain = domainInput.trim();
        result = await client.getTagVisits(tagInput.trim(), params);
      } else if (scope === 'domain') {
        result = await client.getDomainVisits(domainInput.trim(), params);
      } else {
        if (domainInput.trim()) params.domain = domainInput.trim();
        result = await client.getNonOrphanVisits(params);
      }

      setVisits(result.visits.data);
      setPagination(result.visits.pagination);
    } catch (err) {
      setError(formatApiError(err));
    } finally {
      setLoading(false);
    }
  }, [
    client,
    scope,
    shortCodeInput,
    tagInput,
    domainInput,
    orphanType,
    excludeBots,
    startDate,
    endDate,
    page,
    itemsPerPage,
  ]);

  useEffect(() => {
    void loadVisits();
  }, [loadVisits]);

  const pageStats = useMemo(() => {
    let bots = 0;
    const countries = new Map<string, number>();
    const paths = new Map<string, number>();
    for (const v of visits) {
      if (v.potentialBot) bots += 1;
      const country = v.visitLocation?.countryName || v.visitLocation?.countryCode || 'Unknown';
      countries.set(country, (countries.get(country) ?? 0) + 1);
      const pathLabel = extractPathLabel(v.visitedUrl);
      paths.set(pathLabel, (paths.get(pathLabel) ?? 0) + 1);
    }
    const topCountries = Array.from(countries.entries())
      .sort((a, b) => b[1] - a[1])
      .slice(0, 4);
    const topPaths = Array.from(paths.entries())
      .sort((a, b) => b[1] - a[1])
      .slice(0, 4);
    return {
      totalInPage: visits.length,
      bots,
      humans: visits.length - bots,
      topCountries,
      topPaths,
    };
  }, [visits]);

  const switchScope = (next: VisitScope) => {
    startTransition(() => {
      setPage(1);
      setScope(next);
    });
    if (next === 'orphan') {
      navigate('/visits?tab=orphan', { replace: true });
    } else if (next === 'non-orphan') {
      navigate('/visits', { replace: true });
    }
  };

  const handleClearVisits = async () => {
    if (!client) return;
    setClearing(true);
    try {
      if (scope === 'orphan') {
        const res = await client.deleteOrphanVisits();
        notify(`Deleted ${res.deletedVisits} orphan visit(s)`, 'success');
      } else if (scope === 'short-url' && shortCodeInput.trim()) {
        const res = await client.deleteShortUrlVisits(
          shortCodeInput.trim(),
          domainInput.trim() || undefined,
        );
        notify(`Deleted ${res.deletedVisits} short URL visit(s)`, 'success');
      }
      setConfirmClearOpen(false);
      void loadVisits();
    } catch (err) {
      notify(formatApiError(err), 'error');
    } finally {
      setClearing(false);
    }
  };

  if (!client) return null;

  const canClear =
    scope === 'orphan' || (scope === 'short-url' && Boolean(shortCodeInput.trim()));

  return (
    <div className="stack-lg">
      <div className="page-head">
        <div>
          <h1>Visits</h1>
          <p className="muted-text text-sm">
            Explore non-orphan, orphan, short URL, tag, and domain traffic with bot &amp; date
            filtering.
          </p>
        </div>
        <div className="btn-row">
          {canClear && (
            <button
              type="button"
              className="btn btn-danger btn-sm"
              onClick={() => setConfirmClearOpen(true)}
            >
              <TrashIcon width={14} height={14} />
              <span>{scope === 'orphan' ? 'Delete Orphan Visits' : 'Delete URL Visits'}</span>
            </button>
          )}
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            onClick={() => void loadVisits()}
            disabled={loading}
          >
            <RefreshIcon width={14} height={14} />
            <span>Refresh</span>
          </button>
        </div>
      </div>

      <div className="tab-bar" role="tablist" aria-label="Visit scopes">
        {(
          [
            { id: 'non-orphan', label: 'Non-Orphan' },
            { id: 'orphan', label: 'Orphan Visits' },
            { id: 'short-url', label: 'By Short URL' },
            { id: 'tag', label: 'By Tag' },
            { id: 'domain', label: 'By Domain' },
          ] as { id: VisitScope; label: string }[]
        ).map((tab) => (
          <button
            key={tab.id}
            type="button"
            role="tab"
            aria-selected={scope === tab.id}
            className={`tab-btn ${scope === tab.id ? 'active' : ''}`}
            onClick={() => switchScope(tab.id)}
          >
            {tab.label}
          </button>
        ))}
      </div>

      <section className="card filter-card">
        <div className="filter-grid">
          {scope === 'short-url' && (
            <div className="field">
              <label htmlFor="v-shortcode">Short Code *</label>
              <input
                id="v-shortcode"
                type="text"
                className="input input-sm mono"
                value={shortCodeInput}
                onChange={(e) => {
                  setPage(1);
                  setShortCodeInput(e.target.value);
                }}
                placeholder="e.g. abc123"
              />
            </div>
          )}

          {scope === 'tag' && (
            <div className="field">
              <label htmlFor="v-tag">Tag *</label>
              <input
                id="v-tag"
                type="text"
                className="input input-sm"
                value={tagInput}
                onChange={(e) => {
                  setPage(1);
                  setTagInput(e.target.value);
                }}
                placeholder="e.g. campaign"
              />
            </div>
          )}

          {scope === 'orphan' && (
            <div className="field">
              <label htmlFor="v-orphan-type">Orphan Type</label>
              <select
                id="v-orphan-type"
                className="input input-sm"
                value={orphanType}
                onChange={(e) => {
                  setPage(1);
                  setOrphanType(e.target.value as OrphanVisitType | '');
                }}
              >
                <option value="">All types</option>
                <option value="invalid_short_url">invalid_short_url</option>
                <option value="base_url">base_url</option>
                <option value="regular_404">regular_404</option>
              </select>
            </div>
          )}

          <div className="field">
            <label htmlFor="v-domain">
              {scope === 'domain' ? 'Domain *' : 'Domain Filter'}
            </label>
            <input
              id="v-domain"
              list="visits-domains-list"
              className="input input-sm"
              value={domainInput}
              onChange={(e) => {
                setPage(1);
                setDomainInput(e.target.value);
              }}
              placeholder={scope === 'domain' ? 'DEFAULT or example.com' : 'All domains'}
            />
            <datalist id="visits-domains-list">
              <option value="DEFAULT" />
              {availableDomains.map((d) => (
                <option key={d} value={d} />
              ))}
            </datalist>
          </div>

          <div className="field">
            <label htmlFor="v-start">Start Date</label>
            <input
              id="v-start"
              type="datetime-local"
              step="1"
              className="input input-sm"
              value={startDate}
              onChange={(e) => {
                setPage(1);
                setStartDate(e.target.value);
              }}
            />
          </div>

          <div className="field">
            <label htmlFor="v-end">End Date</label>
            <input
              id="v-end"
              type="datetime-local"
              step="1"
              className="input input-sm"
              value={endDate}
              onChange={(e) => {
                setPage(1);
                setEndDate(e.target.value);
              }}
            />
          </div>

          <div className="field">
            <label htmlFor="v-per-page">Per Page</label>
            <select
              id="v-per-page"
              className="input input-sm"
              value={itemsPerPage}
              onChange={(e) => {
                setPage(1);
                setItemsPerPage(Number(e.target.value));
              }}
            >
              <option value={25}>25</option>
              <option value={50}>50</option>
              <option value={100}>100</option>
            </select>
          </div>
        </div>

        <div className="filter-secondary mt-3">
          <label className="checkbox">
            <input
              type="checkbox"
              checked={excludeBots}
              onChange={(e) => {
                setPage(1);
                setExcludeBots(e.target.checked);
              }}
            />
            <span>Exclude potential bots</span>
          </label>
          {(startDate || endDate || domainInput || orphanType || excludeBots) && (
            <button
              type="button"
              className="btn btn-ghost btn-xs"
              onClick={() => {
                setStartDate('');
                setEndDate('');
                setDomainInput('');
                setOrphanType('');
                setExcludeBots(false);
                setPage(1);
              }}
            >
              Reset filters
            </button>
          )}
        </div>
      </section>

      {visits.length > 0 && (
        <section className="card">
          <div className="visits-summary-grid">
            <div>
              <div className="muted-text text-xs">Total Matching</div>
              <div className="summary-metric-val">
                {formatNumber(pagination?.totalItems ?? visits.length)}
              </div>
            </div>
            <div>
              <div className="muted-text text-xs">Page Split</div>
              <div className="summary-metric-val">
                {pageStats.humans}h · {pageStats.bots}b
              </div>
            </div>
            <div>
              <div className="muted-text text-xs">Top Locations (Page)</div>
              <div className="tag-list mt-1">
                {pageStats.topCountries.map(([name, count]) => (
                  <span key={name} className="tag-chip tabular">
                    {name}: {count}
                  </span>
                ))}
              </div>
            </div>
            <div>
              <div className="muted-text text-xs">Top Paths (Page)</div>
              <div className="tag-list mt-1">
                {pageStats.topPaths.map(([p, count]) => (
                  <span key={p} className="tag-chip mono tabular" title={p}>
                    <span className="truncate" style={{ maxWidth: 160 }}>
                      {p}
                    </span>
                    : {count}
                  </span>
                ))}
              </div>
            </div>
          </div>
        </section>
      )}

      {error && <div className="alert alert-error">{error}</div>}

      <section className="card card-flush">
        {visits.length === 0 ? (
          <div className="empty-state-box">
            <p className="muted-text text-sm">
              {loading
                ? 'Loading visits...'
                : scope === 'short-url' && !shortCodeInput.trim()
                  ? 'Enter a short code above to inspect its visits.'
                  : scope === 'tag' && !tagInput.trim()
                    ? 'Enter a tag name above to inspect its visits.'
                    : scope === 'domain' && !domainInput.trim()
                      ? 'Enter a domain above to inspect its visits.'
                      : 'No visits found for the selected filters.'}
            </p>
          </div>
        ) : (
          <>
            <div className="table-wrap">
              <table className="table table-dense">
                <thead>
                  <tr>
                    <th>Date</th>
                    <th>Visited URL</th>
                    <th>{scope === 'orphan' ? 'Type' : 'Redirect URL'}</th>
                    <th>Location</th>
                    <th>Referer</th>
                    <th>Client / User Agent</th>
                  </tr>
                </thead>
                <tbody>
                  {visits.map((v, idx) => (
                    <tr key={`${v.date}-${idx}`}>
                      <td className="text-xs whitespace-nowrap">{formatDateTime(v.date)}</td>
                      <td className="mono text-xs url-cell">
                        <div className="truncate" title={v.visitedUrl ?? ''}>
                          {v.visitedUrl || '—'}
                        </div>
                      </td>
                      <td className="text-xs url-cell">
                        {isOrphanVisit(v) ? (
                          <span className="badge badge-warn">{v.type}</span>
                        ) : (
                          <div className="mono truncate" title={v.redirectUrl ?? ''}>
                            {v.redirectUrl || '—'}
                          </div>
                        )}
                      </td>
                      <td className="text-xs">
                        {v.visitLocation ? (
                          [
                            v.visitLocation.cityName,
                            v.visitLocation.regionName,
                            v.visitLocation.countryCode,
                          ]
                            .filter(Boolean)
                            .join(', ') ||
                          v.visitLocation.countryName ||
                          'Located'
                        ) : (
                          <span className="muted-text">Unlocated</span>
                        )}
                      </td>
                      <td className="text-xs url-cell">
                        <div className="truncate" title={v.referer ?? ''}>
                          {v.referer || <span className="muted-text">Direct</span>}
                        </div>
                      </td>
                      <td className="text-xs url-cell">
                        <div className="ua-cell">
                          {v.potentialBot && <span className="badge badge-neutral">Bot</span>}
                          <span className="truncate" title={v.userAgent ?? ''}>
                            {v.userAgent || '—'}
                          </span>
                        </div>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            <PaginationBar pagination={pagination} onPageChange={setPage} />
          </>
        )}
      </section>

      <Modal
        open={confirmClearOpen}
        onClose={() => setConfirmClearOpen(false)}
        title={
          scope === 'orphan' ? 'Delete All Orphan Visits' : `Delete Visits · ${shortCodeInput}`
        }
        footer={
          <>
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => setConfirmClearOpen(false)}
              disabled={clearing}
            >
              Cancel
            </button>
            <button
              type="button"
              className="btn btn-danger"
              onClick={() => void handleClearVisits()}
              disabled={clearing}
            >
              {clearing ? 'Deleting...' : 'Confirm Delete'}
            </button>
          </>
        }
      >
        <p>
          {scope === 'orphan'
            ? 'Are you sure you want to permanently delete all orphan visits?'
            : `Are you sure you want to permanently delete all recorded visits for "${shortCodeInput}"?`}
        </p>
      </Modal>
    </div>
  );
}
