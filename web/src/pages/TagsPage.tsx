import { useCallback, useEffect, useState, type FormEvent } from 'react';
import type { Pagination, TagInfo, TagsOrderField } from '../api/types';
import { ChartIcon, EditIcon, LinkIcon, RefreshIcon, TrashIcon } from '../components/Icons';
import { Modal } from '../components/Modal';
import { PaginationBar } from '../components/PaginationBar';
import { useToast } from '../components/Toast';
import { useAuth } from '../context/AuthContext';
import { useRouter } from '../router';
import { formatApiError, formatNumber } from '../utils/format';

export function TagsPage() {
  const { client } = useAuth();
  const { navigate } = useRouter();
  const { notify } = useToast();

  const [tags, setTags] = useState<TagInfo[]>([]);
  const [pagination, setPagination] = useState<Pagination | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const [page, setPage] = useState(1);
  const [itemsPerPage, setItemsPerPage] = useState(25);
  const [searchInput, setSearchInput] = useState('');
  const [searchTerm, setSearchTerm] = useState('');
  const [orderBy, setOrderBy] = useState<TagsOrderField>('tag-ASC');

  const [selected, setSelected] = useState<string[]>([]);
  const [renamingTag, setRenamingTag] = useState<string | null>(null);
  const [newName, setNewName] = useState('');
  const [renameError, setRenameError] = useState<string | null>(null);
  const [savingRename, setSavingRename] = useState(false);

  const [deletingTags, setDeletingTags] = useState<string[] | null>(null);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const [deleting, setDeleting] = useState(false);

  useEffect(() => {
    const id = window.setTimeout(() => {
      setPage(1);
      setSearchTerm(searchInput.trim());
    }, 250);
    return () => window.clearTimeout(id);
  }, [searchInput]);

  const loadTags = useCallback(async () => {
    if (!client) return;
    setLoading(true);
    setError(null);
    try {
      const res = await client.listTagsStats({
        page,
        itemsPerPage,
        searchTerm: searchTerm || undefined,
        orderBy,
      });
      setTags(res.tags.data);
      setPagination(res.tags.pagination);
      setSelected([]);
    } catch (err) {
      setError(formatApiError(err));
    } finally {
      setLoading(false);
    }
  }, [client, page, itemsPerPage, searchTerm, orderBy]);

  useEffect(() => {
    void loadTags();
  }, [loadTags]);

  const toggleSelect = (tag: string) => {
    setSelected((prev) =>
      prev.includes(tag) ? prev.filter((t) => t !== tag) : [...prev, tag],
    );
  };

  const toggleAll = () => {
    if (selected.length === tags.length) {
      setSelected([]);
    } else {
      setSelected(tags.map((t) => t.tag));
    }
  };

  const handleRenameSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (!client || !renamingTag) return;
    if (!newName.trim()) {
      setRenameError('New tag name is required.');
      return;
    }
    setSavingRename(true);
    setRenameError(null);
    try {
      await client.renameTag(renamingTag, newName.trim());
      notify(`Renamed tag "${renamingTag}" → "${newName.trim()}"`, 'success');
      setRenamingTag(null);
      void loadTags();
    } catch (err) {
      setRenameError(formatApiError(err));
    } finally {
      setSavingRename(false);
    }
  };

  const confirmDelete = async () => {
    if (!client || !deletingTags || deletingTags.length === 0) return;
    setDeleting(true);
    setDeleteError(null);
    try {
      await client.deleteTags(deletingTags);
      notify(`Deleted ${deletingTags.length} tag(s)`, 'success');
      setDeletingTags(null);
      void loadTags();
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
          <h1>Tags</h1>
          <p className="muted-text text-sm">
            Inspect tag usage statistics, rename tags, delete unused tags, or view tag visit traffic.
          </p>
        </div>
        <div className="btn-row">
          {selected.length > 0 && (
            <button
              type="button"
              className="btn btn-danger btn-sm"
              onClick={() => {
                setDeleteError(null);
                setDeletingTags(selected);
              }}
            >
              <TrashIcon />
              <span>Delete Selected ({selected.length})</span>
            </button>
          )}
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            onClick={() => void loadTags()}
            disabled={loading}
          >
            <RefreshIcon />
            <span>Refresh</span>
          </button>
        </div>
      </div>

      <section className="card filter-card">
        <div className="filter-grid">
          <div className="field">
            <label htmlFor="tag-search">Search Tag</label>
            <input
              id="tag-search"
              type="search"
              className="input input-sm"
              value={searchInput}
              onChange={(e) => setSearchInput(e.target.value)}
              placeholder="Filter tags..."
            />
          </div>
          <div className="field">
            <label htmlFor="tag-order">Order By</label>
            <select
              id="tag-order"
              className="input input-sm"
              value={orderBy}
              onChange={(e) => {
                setPage(1);
                setOrderBy(e.target.value as TagsOrderField);
              }}
            >
              <option value="tag-ASC">Name (A–Z)</option>
              <option value="tag-DESC">Name (Z–A)</option>
              <option value="shortUrlsCount-DESC">Most Short URLs</option>
              <option value="shortUrlsCount-ASC">Fewest Short URLs</option>
              <option value="visits-DESC">Most Visits</option>
              <option value="visits-ASC">Fewest Visits</option>
              <option value="nonBotVisits-DESC">Most Human Visits</option>
              <option value="nonBotVisits-ASC">Fewest Human Visits</option>
            </select>
          </div>
          <div className="field">
            <label htmlFor="tag-per-page">Per Page</label>
            <select
              id="tag-per-page"
              className="input input-sm"
              value={itemsPerPage}
              onChange={(e) => {
                setPage(1);
                setItemsPerPage(Number(e.target.value));
              }}
            >
              <option value={25}>25</option>
              <option value={50}>50</option>
              <option value={-1}>All</option>
            </select>
          </div>
        </div>
      </section>

      {error && <div className="alert alert-error">{error}</div>}

      <section className="card card-flush">
        {tags.length === 0 ? (
          <div className="empty-state-box">
            <p className="muted-text">{loading ? 'Loading tags...' : 'No tags found.'}</p>
          </div>
        ) : (
          <>
            <div className="table-wrap">
              <table className="table">
                <thead>
                  <tr>
                    <th style={{ width: 36 }}>
                      <input
                        type="checkbox"
                        aria-label="Select all tags"
                        checked={tags.length > 0 && selected.length === tags.length}
                        onChange={toggleAll}
                      />
                    </th>
                    <th>Tag</th>
                    <th className="text-right">Short URLs</th>
                    <th className="text-right">Total Visits</th>
                    <th className="text-right">Human</th>
                    <th className="text-right">Bots</th>
                    <th className="text-right">Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {tags.map((item) => (
                    <tr key={item.tag}>
                      <td>
                        <input
                          type="checkbox"
                          aria-label={`Select tag ${item.tag}`}
                          checked={selected.includes(item.tag)}
                          onChange={() => toggleSelect(item.tag)}
                        />
                      </td>
                      <td>
                        <span className="tag-chip">{item.tag}</span>
                      </td>
                      <td className="text-right mono">{formatNumber(item.shortUrlsCount)}</td>
                      <td className="text-right mono font-medium">
                        {formatNumber(item.visitsSummary.total)}
                      </td>
                      <td className="text-right mono">{formatNumber(item.visitsSummary.nonBots)}</td>
                      <td className="text-right mono muted-text">
                        {formatNumber(item.visitsSummary.bots)}
                      </td>
                      <td className="text-right">
                        <div className="btn-row-end">
                          <button
                            type="button"
                            className="icon-btn"
                            title="View short URLs with this tag"
                            onClick={() =>
                              navigate(`/short-urls?tag=${encodeURIComponent(item.tag)}`)
                            }
                          >
                            <LinkIcon />
                          </button>
                          <button
                            type="button"
                            className="icon-btn"
                            title="View tag visits"
                            onClick={() => navigate(`/visits?tag=${encodeURIComponent(item.tag)}`)}
                          >
                            <ChartIcon />
                          </button>
                          <button
                            type="button"
                            className="icon-btn"
                            title="Rename tag"
                            onClick={() => {
                              setRenameError(null);
                              setNewName(item.tag);
                              setRenamingTag(item.tag);
                            }}
                          >
                            <EditIcon />
                          </button>
                          <button
                            type="button"
                            className="icon-btn icon-btn-danger"
                            title="Delete tag"
                            onClick={() => {
                              setDeleteError(null);
                              setDeletingTags([item.tag]);
                            }}
                          >
                            <TrashIcon />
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

      <Modal
        open={Boolean(renamingTag)}
        onClose={() => setRenamingTag(null)}
        title={`Rename Tag · ${renamingTag ?? ''}`}
        footer={
          <>
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => setRenamingTag(null)}
              disabled={savingRename}
            >
              Cancel
            </button>
            <button
              type="submit"
              form="rename-tag-form"
              className="btn btn-primary"
              disabled={savingRename}
            >
              {savingRename ? 'Renaming...' : 'Rename Tag'}
            </button>
          </>
        }
      >
        <form id="rename-tag-form" onSubmit={handleRenameSubmit} className="form-stack">
          {renameError && <div className="alert alert-error">{renameError}</div>}
          <div className="field">
            <label htmlFor="tag-new-name">New Tag Name</label>
            <input
              id="tag-new-name"
              type="text"
              className="input"
              value={newName}
              onChange={(e) => setNewName(e.target.value)}
              required
            />
          </div>
        </form>
      </Modal>

      <Modal
        open={Boolean(deletingTags)}
        onClose={() => setDeletingTags(null)}
        title="Delete Tag(s)"
        footer={
          <>
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => setDeletingTags(null)}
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
              {deleting ? 'Deleting...' : 'Delete'}
            </button>
          </>
        }
      >
        {deleteError && <div className="alert alert-error mb-3">{deleteError}</div>}
        <p>
          Delete {deletingTags?.length === 1 ? `tag "${deletingTags[0]}"` : `${deletingTags?.length} selected tags`}?
          Short URLs will remain intact, but the tag association will be removed.
        </p>
      </Modal>
    </div>
  );
}
