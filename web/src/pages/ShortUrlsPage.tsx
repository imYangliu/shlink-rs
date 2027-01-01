import {
  Suspense,
  lazy,
  useCallback,
  useEffect,
  useRef,
  useState,
  useTransition,
} from 'react';
import type { Pagination, ShortUrl, ShortUrlOrderField } from '../api/types';
import {
  ChartIcon,
  CopyIcon,
  EditIcon,
  ExternalIcon,
  PlusIcon,
  QrIcon,
  RefreshIcon,
  RulesIcon,
  SearchIcon,
  TrashIcon,
} from '../components/Icons';
import { Modal } from '../components/Modal';
import { PaginationBar } from '../components/PaginationBar';
import { useToast } from '../components/Toast';
import { useAuth } from '../context/AuthContext';
import { useRouter } from '../router';
import { copyToClipboard, formatApiError, formatDateTime, formatNumber } from '../utils/format';

const CreateEditShortUrlModal = lazy(() =>
  import('../components/CreateEditShortUrlModal').then((m) => ({
    default: m.CreateEditShortUrlModal,
  })),
);
const QrCodeModal = lazy(() =>
  import('../components/QrCodeModal').then((m) => ({ default: m.QrCodeModal })),
);
const RedirectRulesModal = lazy(() =>
  import('../components/RedirectRulesModal').then((m) => ({ default: m.RedirectRulesModal })),
);

export function ShortUrlsPage() {
  const { client } = useAuth();
  const { query, navigate } = useRouter();
  const { notify } = useToast();
  const [, startTransition] = useTransition();
  const searchRef = useRef<HTMLInputElement>(null);

  const initialTag = query.get('tag') ?? '';
  const initialDomain = query.get('domain') ?? '';

  const [items, setItems] = useState<ShortUrl[]>([]);
  const [pagination, setPagination] = useState<Pagination | null>(null);
  const [availableDomains, setAvailableDomains] = useState<string[]>([]);
  const [availableTags, setAvailableTags] = useState<string[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  // Filters
  const [page, setPage] = useState(1);
  const [itemsPerPage, setItemsPerPage] = useState(10);
  const [searchInput, setSearchInput] = useState('');
  const [searchTerm, setSearchTerm] = useState('');
  const [selectedTags, setSelectedTags] = useState<string[]>(initialTag ? [initialTag] : []);
  const [tagsMode, setTagsMode] = useState<'any' | 'all'>('any');
  const [domainFilter, setDomainFilter] = useState(initialDomain);
  const [orderBy, setOrderBy] = useState<ShortUrlOrderField>('dateCreated-DESC');
  const [excludeMaxVisitsReached, setExcludeMaxVisitsReached] = useState(false);
  const [excludePastValidUntil, setExcludePastValidUntil] = useState(false);

  // Modals
  const [createOpen, setCreateOpen] = useState(false);
  const [editingItem, setEditingItem] = useState<ShortUrl | null>(null);
  const [qrItem, setQrItem] = useState<ShortUrl | null>(null);
  const [rulesItem, setRulesItem] = useState<ShortUrl | null>(null);
  const [deletingItem, setDeletingItem] = useState<ShortUrl | null>(null);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const [deleting, setDeleting] = useState(false);

  // Focus search on `/` shortcut (instant, no animation)
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== '/' || e.metaKey || e.ctrlKey || e.altKey) return;
      const target = e.target as HTMLElement | null;
      const tag = target?.tagName?.toLowerCase();
      if (tag === 'input' || tag === 'textarea' || tag === 'select' || target?.isContentEditable) {
        return;
      }
      e.preventDefault();
      searchRef.current?.focus();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, []);

  // Sync tag/domain when URL query changes
  useEffect(() => {
    const qTag = query.get('tag');
    setSelectedTags(qTag ? [qTag] : []);
    const qDom = query.get('domain');
    setDomainFilter(qDom ?? '');
    setPage(1);
  }, [query]);

  // Debounce search
  useEffect(() => {
    const id = window.setTimeout(() => {
      startTransition(() => {
        setPage(1);
        setSearchTerm(searchInput.trim());
      });
    }, 260);
    return () => window.clearTimeout(id);
  }, [searchInput]);

  useEffect(() => {
    if (!client) return;
    Promise.all([
      client.listDomains().then((res) => setAvailableDomains(res.domains.data.map((d) => d.domain))),
      client
        .listTagsStats({ itemsPerPage: -1, orderBy: 'tag-ASC' })
        .then((res) => setAvailableTags(res.tags.data.map((t) => t.tag))),
    ]).catch(() => {});
  }, [client]);

  const loadShortUrls = useCallback(async () => {
    if (!client) return;
    setLoading(true);
    setError(null);
    try {
      const res = await client.listShortUrls({
        page,
        itemsPerPage,
        searchTerm: searchTerm || undefined,
        tags: selectedTags.length > 0 ? selectedTags : undefined,
        tagsMode: selectedTags.length > 0 ? tagsMode : undefined,
        domain: domainFilter || undefined,
        orderBy,
        excludeMaxVisitsReached,
        excludePastValidUntil,
      });
      setItems(res.shortUrls.data);
      setPagination(res.shortUrls.pagination);
    } catch (err) {
      setError(formatApiError(err));
    } finally {
      setLoading(false);
    }
  }, [
    client,
    page,
    itemsPerPage,
    searchTerm,
    selectedTags,
    tagsMode,
    domainFilter,
    orderBy,
    excludeMaxVisitsReached,
    excludePastValidUntil,
  ]);

  useEffect(() => {
    void loadShortUrls();
  }, [loadShortUrls]);

  const toggleFilterTag = (tag: string) => {
    startTransition(() => {
      setPage(1);
      setSelectedTags((prev) =>
        prev.includes(tag) ? prev.filter((t) => t !== tag) : [...prev, tag],
      );
    });
  };

  const confirmDelete = async () => {
    if (!client || !deletingItem) return;
    setDeleting(true);
    setDeleteError(null);
    try {
      await client.deleteShortUrl(deletingItem.shortCode, deletingItem.domain);
      notify(`Deleted short URL ${deletingItem.shortCode}`, 'success');
      setDeletingItem(null);
      void loadShortUrls();
    } catch (err) {
      setDeleteError(formatApiError(err));
    } finally {
      setDeleting(false);
    }
  };

  if (!client) return null;

  return (
    <div className="stack-lg">
      <div className="page-head">
        <div>
          <h1>Short URLs</h1>
          <p className="muted-text text-sm">
            Create, filter, edit, inspect QR codes, and configure conditional redirect rules.
          </p>
        </div>
        <div className="btn-row">
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            onClick={() => void loadShortUrls()}
            disabled={loading}
          >
            <RefreshIcon width={14} height={14} />
            <span>Refresh</span>
          </button>
          <button
            type="button"
            className="btn btn-primary btn-sm"
            onClick={() => {
              setEditingItem(null);
              setCreateOpen(true);
            }}
          >
            <PlusIcon width={14} height={14} />
            <span>Create Short URL</span>
          </button>
        </div>
      </div>

      <section className="card filter-card">
        <div className="filter-grid">
          <div className="field">
            <label htmlFor="su-search">Search</label>
            <div className="search-wrap">
              <SearchIcon className="search-icon" />
              <input
                ref={searchRef}
                id="su-search"
                type="search"
                className="input input-sm"
                value={searchInput}
                onChange={(e) => setSearchInput(e.target.value)}
                placeholder="shortCode, URL, title, tag..."
              />
              {!searchInput && <span className="kbd-hint">/</span>}
            </div>
          </div>

          <div className="field">
            <label htmlFor="su-domain-filter">Domain</label>
            <select
              id="su-domain-filter"
              className="input input-sm"
              value={domainFilter}
              onChange={(e) => {
                const value = e.target.value;
                startTransition(() => {
                  setPage(1);
                  setDomainFilter(value);
                });
              }}
            >
              <option value="">All domains</option>
              <option value="DEFAULT">DEFAULT (default domain)</option>
              {availableDomains.map((d) => (
                <option key={d} value={d}>
                  {d}
                </option>
              ))}
            </select>
          </div>

          <div className="field">
            <label htmlFor="su-order">Order By</label>
            <select
              id="su-order"
              className="input input-sm"
              value={orderBy}
              onChange={(e) => {
                const value = e.target.value as ShortUrlOrderField;
                startTransition(() => {
                  setPage(1);
                  setOrderBy(value);
                });
              }}
            >
              <option value="dateCreated-DESC">Newest first</option>
              <option value="dateCreated-ASC">Oldest first</option>
              <option value="visits-DESC">Most visits</option>
              <option value="visits-ASC">Fewest visits</option>
              <option value="nonBotVisits-DESC">Most human visits</option>
              <option value="nonBotVisits-ASC">Fewest human visits</option>
              <option value="shortCode-ASC">Short code (A–Z)</option>
              <option value="shortCode-DESC">Short code (Z–A)</option>
              <option value="longUrl-ASC">Long URL (A–Z)</option>
              <option value="longUrl-DESC">Long URL (Z–A)</option>
              <option value="title-ASC">Title (A–Z)</option>
              <option value="title-DESC">Title (Z–A)</option>
            </select>
          </div>

          <div className="field">
            <label htmlFor="su-per-page">Per Page</label>
            <select
              id="su-per-page"
              className="input input-sm"
              value={itemsPerPage}
              onChange={(e) => {
                setPage(1);
                setItemsPerPage(Number(e.target.value));
              }}
            >
              <option value={10}>10</option>
              <option value={25}>25</option>
              <option value={50}>50</option>
            </select>
          </div>
        </div>

        <div className="filter-secondary mt-3">
          <div className="checkbox-row">
            <label className="checkbox">
              <input
                type="checkbox"
                checked={excludeMaxVisitsReached}
                onChange={(e) => {
                  setPage(1);
                  setExcludeMaxVisitsReached(e.target.checked);
                }}
              />
              <span>Exclude max visits reached</span>
            </label>
            <label className="checkbox">
              <input
                type="checkbox"
                checked={excludePastValidUntil}
                onChange={(e) => {
                  setPage(1);
                  setExcludePastValidUntil(e.target.checked);
                }}
              />
              <span>Exclude expired</span>
            </label>
          </div>

          {selectedTags.length > 0 && (
            <div className="selected-tags-bar">
              <span className="text-xs muted-text">Active tags ({tagsMode}):</span>
              {selectedTags.map((t) => (
                <button
                  key={t}
                  type="button"
                  className="tag-chip tag-chip-active clickable"
                  onClick={() => toggleFilterTag(t)}
                  title="Click to remove tag filter"
                >
                  {t} ×
                </button>
              ))}
              {selectedTags.length > 1 && (
                <button
                  type="button"
                  className="btn btn-ghost btn-xs"
                  onClick={() => setTagsMode((m) => (m === 'any' ? 'all' : 'any'))}
                >
                  Mode: {tagsMode.toUpperCase()}
                </button>
              )}
              <button
                type="button"
                className="btn btn-ghost btn-xs"
                onClick={() => {
                  setPage(1);
                  setSelectedTags([]);
                }}
              >
                Clear tags
              </button>
            </div>
          )}
        </div>

        {availableTags.length > 0 && (
          <div className="tag-filter-strip mt-3">
            <span className="text-xs muted-text">Tags:</span>
            {availableTags.slice(0, 18).map((tag) => {
              const active = selectedTags.includes(tag);
              return (
                <button
                  key={tag}
                  type="button"
                  className={`tag-chip clickable ${active ? 'tag-chip-active' : ''}`}
                  onClick={() => toggleFilterTag(tag)}
                >
                  {tag}
                </button>
              );
            })}
          </div>
        )}
      </section>

      {error && <div className="alert alert-error">{error}</div>}

      <section className="card card-flush">
        {items.length === 0 ? (
          <div className="empty-state-box">
            <p className="muted-text text-sm">
              {loading ? 'Loading short URLs...' : 'No short URLs match your current filters.'}
            </p>
            {!loading && (
              <button
                type="button"
                className="btn btn-primary btn-sm"
                onClick={() => {
                  setEditingItem(null);
                  setCreateOpen(true);
                }}
              >
                <PlusIcon width={14} height={14} />
                <span>Create Short URL</span>
              </button>
            )}
          </div>
        ) : (
          <>
            <div className="table-wrap">
              <table className="table">
                <thead>
                  <tr>
                    <th>Short URL</th>
                    <th>Destination &amp; Title</th>
                    <th>Tags</th>
                    <th className="text-right">Visits</th>
                    <th>Meta</th>
                    <th className="text-right">Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {items.map((item) => (
                    <tr key={`${item.domain ?? 'default'}-${item.shortCode}`}>
                      <td>
                        <div className="short-code-cell">
                          <a
                            href={item.shortUrl}
                            target="_blank"
                            rel="noreferrer"
                            className="mono font-medium"
                          >
                            {item.shortCode}
                          </a>
                          <button
                            type="button"
                            className="icon-btn"
                            title="Copy short URL"
                            onClick={() =>
                              void copyToClipboard(item.shortUrl).then((ok) =>
                                notify(
                                  ok ? `Copied ${item.shortUrl}` : 'Copy failed',
                                  ok ? 'success' : 'error',
                                ),
                              )
                            }
                          >
                            <CopyIcon width={13} height={13} />
                          </button>
                        </div>
                        <div className="muted-text text-xs">
                          {item.domain ?? 'Default'} · {formatDateTime(item.dateCreated)}
                        </div>
                      </td>

                      <td className="url-cell">
                        {item.title && <div className="font-medium truncate">{item.title}</div>}
                        <a
                          href={item.longUrl}
                          target="_blank"
                          rel="noreferrer"
                          className="muted-text text-xs truncate block"
                          title={item.longUrl}
                        >
                          {item.longUrl}
                        </a>
                      </td>

                      <td>
                        <div className="tag-list">
                          {item.tags.length === 0 ? (
                            <span className="muted-text text-xs">—</span>
                          ) : (
                            item.tags.map((tag) => (
                              <button
                                key={tag}
                                type="button"
                                className="tag-chip clickable"
                                onClick={() => toggleFilterTag(tag)}
                              >
                                {tag}
                              </button>
                            ))
                          )}
                        </div>
                      </td>

                      <td className="text-right">
                        <button
                          type="button"
                          className="link-btn mono font-medium"
                          onClick={() =>
                            navigate(
                              `/visits?shortCode=${encodeURIComponent(item.shortCode)}${
                                item.domain ? `&domain=${encodeURIComponent(item.domain)}` : ''
                              }`,
                            )
                          }
                          title="Inspect visits"
                        >
                          {formatNumber(item.visitsSummary.total)}
                        </button>
                        <div className="muted-text text-xs tabular">
                          {formatNumber(item.visitsSummary.nonBots)}h /{' '}
                          {formatNumber(item.visitsSummary.bots)}b
                        </div>
                      </td>

                      <td>
                        <div className="meta-badges">
                          {item.hasRedirectRules && (
                            <span className="badge badge-info">Rules</span>
                          )}
                          {item.crawlable && <span className="badge badge-neutral">Crawl</span>}
                          {item.meta.maxVisits !== null && (
                            <span className="badge badge-neutral">Max {item.meta.maxVisits}</span>
                          )}
                          {item.meta.validUntil && (
                            <span className="badge badge-warn">
                              Until {formatDateTime(item.meta.validUntil)}
                            </span>
                          )}
                          {!item.hasRedirectRules &&
                            !item.crawlable &&
                            item.meta.maxVisits === null &&
                            !item.meta.validUntil && (
                              <span className="muted-text text-xs">Standard</span>
                            )}
                        </div>
                      </td>

                      <td className="text-right">
                        <div className="btn-row-end">
                          <button
                            type="button"
                            className="icon-btn"
                            title="Visits Analytics"
                            onClick={() =>
                              navigate(
                                `/visits?shortCode=${encodeURIComponent(item.shortCode)}${
                                  item.domain ? `&domain=${encodeURIComponent(item.domain)}` : ''
                                }`,
                              )
                            }
                          >
                            <ChartIcon width={14} height={14} />
                          </button>
                          <button
                            type="button"
                            className="icon-btn"
                            title="QR Code"
                            onClick={() => setQrItem(item)}
                          >
                            <QrIcon width={14} height={14} />
                          </button>
                          <button
                            type="button"
                            className="icon-btn"
                            title="Redirect Rules"
                            onClick={() => setRulesItem(item)}
                          >
                            <RulesIcon width={14} height={14} />
                          </button>
                          <button
                            type="button"
                            className="icon-btn"
                            title="Edit Short URL"
                            onClick={() => {
                              setEditingItem(item);
                              setCreateOpen(true);
                            }}
                          >
                            <EditIcon width={14} height={14} />
                          </button>
                          <a
                            href={item.shortUrl}
                            target="_blank"
                            rel="noreferrer"
                            className="icon-btn"
                            title="Open Short URL"
                          >
                            <ExternalIcon width={14} height={14} />
                          </a>
                          <button
                            type="button"
                            className="icon-btn icon-btn-danger"
                            title="Delete Short URL"
                            onClick={() => {
                              setDeleteError(null);
                              setDeletingItem(item);
                            }}
                          >
                            <TrashIcon width={14} height={14} />
                          </button>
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

      {createOpen && (
        <Suspense fallback={null}>
          <CreateEditShortUrlModal
            open
            client={client}
            editing={editingItem}
            availableDomains={availableDomains}
            onClose={() => {
              setCreateOpen(false);
              setEditingItem(null);
            }}
            onSaved={() => {
              setCreateOpen(false);
              setEditingItem(null);
              void loadShortUrls();
            }}
          />
        </Suspense>
      )}

      {qrItem && (
        <Suspense fallback={null}>
          <QrCodeModal
            open
            client={client}
            shortUrl={qrItem}
            onClose={() => setQrItem(null)}
          />
        </Suspense>
      )}

      {rulesItem && (
        <Suspense fallback={null}>
          <RedirectRulesModal
            open
            client={client}
            shortUrl={rulesItem}
            onClose={() => setRulesItem(null)}
            onUpdated={() => void loadShortUrls()}
          />
        </Suspense>
      )}

      <Modal
        open={Boolean(deletingItem)}
        onClose={() => setDeletingItem(null)}
        title={`Delete Short URL · ${deletingItem?.shortCode ?? ''}`}
        subtitle={deletingItem?.shortUrl}
        footer={
          <>
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => setDeletingItem(null)}
              disabled={deleting}
            >
              Cancel
            </button>
            <button
              type="button"
              className="btn btn-danger"
              onClick={() => void confirmDelete()}
              disabled={deleting}
            >
              {deleting ? 'Deleting...' : 'Delete Permanently'}
            </button>
          </>
        }
      >
        {deleteError && <div className="alert alert-error mb-3">{deleteError}</div>}
        <p>
          Are you sure you want to delete <strong>{deletingItem?.shortCode}</strong> (destination:{' '}
          <span className="mono text-sm">{deletingItem?.longUrl}</span>)?
        </p>
        <p className="muted-text text-xs mt-2">
          Note: Shlink enforces a deletion visits threshold (default 15 visits). Short URLs
          exceeding the threshold return <code>422 invalid-short-url-deletion</code>.
        </p>
      </Modal>
    </div>
  );
}
