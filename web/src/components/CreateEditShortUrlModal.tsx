import { useEffect, useState, type FormEvent } from 'react';
import type { ShlinkApiClient } from '../api/client';
import type { ShortUrl, ShortUrlCreation, ShortUrlEdition } from '../api/types';
import {
  formatApiError,
  isoToLocalInputValue,
  localInputValueToIso,
} from '../utils/format';
import { Modal } from './Modal';
import { useToast } from './Toast';

interface CreateEditShortUrlModalProps {
  open: boolean;
  client: ShlinkApiClient;
  editing: ShortUrl | null;
  availableDomains: string[];
  onClose: () => void;
  onSaved: (saved: ShortUrl, isEdit: boolean) => void;
}

export function CreateEditShortUrlModal({
  open,
  client,
  editing,
  availableDomains,
  onClose,
  onSaved,
}: CreateEditShortUrlModalProps) {
  const { notify } = useToast();

  const [longUrl, setLongUrl] = useState('');
  const [title, setTitle] = useState('');
  const [tags, setTags] = useState<string[]>([]);
  const [tagDraft, setTagDraft] = useState('');
  const [customSlug, setCustomSlug] = useState('');
  const [pathPrefix, setPathPrefix] = useState('');
  const [shortCodeLength, setShortCodeLength] = useState('');
  const [domain, setDomain] = useState('');
  const [validSince, setValidSince] = useState('');
  const [validUntil, setValidUntil] = useState('');
  const [maxVisits, setMaxVisits] = useState('');
  const [crawlable, setCrawlable] = useState(false);
  const [forwardQuery, setForwardQuery] = useState(true);
  const [findIfExists, setFindIfExists] = useState(false);
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setError(null);
    if (editing) {
      setLongUrl(editing.longUrl);
      setTitle(editing.title ?? '');
      setTags(editing.tags ?? []);
      setTagDraft('');
      setCustomSlug(editing.shortCode);
      setPathPrefix('');
      setShortCodeLength('');
      setDomain(editing.domain ?? '');
      setValidSince(isoToLocalInputValue(editing.meta.validSince));
      setValidUntil(isoToLocalInputValue(editing.meta.validUntil));
      setMaxVisits(editing.meta.maxVisits !== null ? String(editing.meta.maxVisits) : '');
      setCrawlable(editing.crawlable);
      setForwardQuery(editing.forwardQuery);
      setFindIfExists(false);
      setShowAdvanced(
        Boolean(
          editing.title ||
            editing.meta.validSince ||
            editing.meta.validUntil ||
            editing.meta.maxVisits !== null ||
            editing.crawlable ||
            !editing.forwardQuery,
        ),
      );
    } else {
      setLongUrl('');
      setTitle('');
      setTags([]);
      setTagDraft('');
      setCustomSlug('');
      setPathPrefix('');
      setShortCodeLength('');
      setDomain('');
      setValidSince('');
      setValidUntil('');
      setMaxVisits('');
      setCrawlable(false);
      setForwardQuery(true);
      setFindIfExists(false);
      setShowAdvanced(false);
    }
  }, [open, editing]);

  const addDraftTags = (raw: string) => {
    const incoming = raw
      .split(',')
      .map((s) => s.trim().toLowerCase().replace(/\s+/g, '-'))
      .filter(Boolean);
    if (incoming.length === 0) return;
    setTags((prev) => Array.from(new Set([...prev, ...incoming])));
    setTagDraft('');
  };

  const removeTag = (tag: string) => {
    setTags((prev) => prev.filter((t) => t !== tag));
  };

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    setError(null);

    const pendingTags = tagDraft
      .split(',')
      .map((s) => s.trim().toLowerCase().replace(/\s+/g, '-'))
      .filter(Boolean);
    const mergedTags = Array.from(new Set([...tags, ...pendingTags]));

    if (!longUrl.trim()) {
      setError('Long URL is required.');
      return;
    }

    const parsedMaxVisits = maxVisits.trim() ? Number(maxVisits.trim()) : null;
    if (parsedMaxVisits !== null && (!Number.isInteger(parsedMaxVisits) || parsedMaxVisits < 0 || parsedMaxVisits > 2147483647)) {
      setError('Max visits must be an integer between 0 and 2147483647.');
      return;
    }

    const parsedLength = shortCodeLength.trim() ? Number(shortCodeLength.trim()) : undefined;
    if (parsedLength !== undefined && (!Number.isInteger(parsedLength) || parsedLength < 4 || parsedLength > 255)) {
      setError('Short code length must be between 4 and 255.');
      return;
    }

    setSaving(true);
    try {
      if (editing) {
        const payload: ShortUrlEdition = {
          longUrl: longUrl.trim(),
          tags: mergedTags,
          ...(title !== (editing.title ?? '') && { title: title.trim() || null }),
          ...(validSince !== isoToLocalInputValue(editing.meta.validSince) && { validSince: localInputValueToIso(validSince) }),
          ...(validUntil !== isoToLocalInputValue(editing.meta.validUntil) && { validUntil: localInputValueToIso(validUntil) }),
          maxVisits: parsedMaxVisits,
          crawlable,
          forwardQuery,
        };
        const updated = await client.editShortUrl(editing.shortCode, payload, editing.domain);
        notify(`Updated ${updated.shortCode}`, 'success');
        onSaved(updated, true);
      } else {
        const payload: ShortUrlCreation = {
          longUrl: longUrl.trim(),
          tags: mergedTags,
          crawlable,
          forwardQuery,
        };
        if (title.trim()) payload.title = title.trim();
        if (customSlug.trim()) payload.customSlug = customSlug.trim();
        if (pathPrefix.trim()) payload.pathPrefix = pathPrefix.trim();
        if (parsedLength !== undefined) payload.shortCodeLength = parsedLength;
        if (domain.trim()) payload.domain = domain.trim();
        const vs = localInputValueToIso(validSince);
        if (vs) payload.validSince = vs;
        const vu = localInputValueToIso(validUntil);
        if (vu) payload.validUntil = vu;
        if (parsedMaxVisits !== null) payload.maxVisits = parsedMaxVisits;
        if (findIfExists) payload.findIfExists = true;

        const created = await client.createShortUrl(payload);
        notify(`Short URL created: ${created.shortUrl}`, 'success');
        onSaved(created, false);
      }
    } catch (err) {
      setError(formatApiError(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      open={open}
      onClose={onClose}
      size="lg"
      title={editing ? `Edit Short URL · ${editing.shortCode}` : 'Create Short URL'}
      subtitle={
        editing
          ? `Domain: ${editing.domain ?? 'Default'}`
          : 'Generate a new short URL or return an existing match.'
      }
      footer={
        <>
          <button type="button" className="btn btn-secondary" onClick={onClose} disabled={saving}>
            Cancel
          </button>
          <button type="submit" form="short-url-form" className="btn btn-primary" disabled={saving}>
            {saving ? 'Saving...' : editing ? 'Save Changes' : 'Create Short URL'}
          </button>
        </>
      }
    >
      <form id="short-url-form" onSubmit={handleSubmit} className="form-stack">
        {error && <div className="alert alert-error">{error}</div>}

        <div className="field">
          <label htmlFor="su-long-url">Long URL *</label>
          <input
            id="su-long-url"
            type="url"
            className="input"
            value={longUrl}
            onChange={(e) => setLongUrl(e.target.value)}
            placeholder="https://example.com/very/long/destination"
            required
          />
        </div>

        <div className="field">
          <label htmlFor="su-tags">Tags</label>
          <div className="tag-input-wrap">
            {tags.map((tag) => (
              <span key={tag} className="tag-chip">
                {tag}
                <button
                  type="button"
                  className="tag-chip-x"
                  onClick={() => removeTag(tag)}
                  aria-label={`Remove tag ${tag}`}
                >
                  ×
                </button>
              </span>
            ))}
            <input
              id="su-tags"
              type="text"
              className="tag-draft-input"
              value={tagDraft}
              onChange={(e) => setTagDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' || e.key === ',') {
                  e.preventDefault();
                  addDraftTags(tagDraft);
                } else if (e.key === 'Backspace' && !tagDraft && tags.length > 0) {
                  setTags((prev) => prev.slice(0, -1));
                }
              }}
              onBlur={() => addDraftTags(tagDraft)}
              placeholder="Type tag and press Enter or comma..."
            />
          </div>
        </div>

        {!editing && (
          <div className="grid-3">
            <div className="field">
              <label htmlFor="su-custom-slug">Custom Slug</label>
              <input
                id="su-custom-slug"
                type="text"
                className="input"
                value={customSlug}
                onChange={(e) => setCustomSlug(e.target.value)}
                placeholder="my-campaign"
              />
            </div>
            <div className="field">
              <label htmlFor="su-path-prefix">Path Prefix</label>
              <input
                id="su-path-prefix"
                type="text"
                className="input"
                value={pathPrefix}
                onChange={(e) => setPathPrefix(e.target.value)}
                placeholder="promo"
              />
            </div>
            <div className="field">
              <label htmlFor="su-domain">Domain</label>
              <input
                id="su-domain"
                list="shlink-domains-datalist"
                className="input"
                value={domain}
                onChange={(e) => setDomain(e.target.value)}
                placeholder="Default domain"
              />
              <datalist id="shlink-domains-datalist">
                {availableDomains.map((d) => (
                  <option key={d} value={d} />
                ))}
              </datalist>
            </div>
          </div>
        )}

        <div>
          <button
            type="button"
            className="btn btn-ghost btn-sm"
            onClick={() => setShowAdvanced((v) => !v)}
          >
            {showAdvanced ? '▾ Hide Advanced Options' : '▸ Show Advanced Options (Title, Validity, Limits)'}
          </button>
        </div>

        {showAdvanced && (
          <div className="advanced-box">
            <div className="grid-2">
              <div className="field">
                <label htmlFor="su-title">Title</label>
                <input
                  id="su-title"
                  type="text"
                  className="input"
                  value={title}
                  onChange={(e) => setTitle(e.target.value)}
                  placeholder="Optional title (empty clears)"
                />
              </div>
              <div className="field">
                <label htmlFor="su-max-visits">Max Visits</label>
                <input
                  id="su-max-visits"
                  type="number"
                  min="0"
                  className="input"
                  value={maxVisits}
                  onChange={(e) => setMaxVisits(e.target.value)}
                  placeholder="Unlimited"
                />
              </div>
            </div>

            <div className="grid-2">
              <div className="field">
                <label htmlFor="su-valid-since">Valid Since</label>
                <input
                  id="su-valid-since"
                  type="datetime-local" step="1"
                  className="input"
                  value={validSince}
                  onChange={(e) => setValidSince(e.target.value)}
                />
              </div>
              <div className="field">
                <label htmlFor="su-valid-until">Valid Until</label>
                <input
                  id="su-valid-until"
                  type="datetime-local" step="1"
                  className="input"
                  value={validUntil}
                  onChange={(e) => setValidUntil(e.target.value)}
                />
              </div>
            </div>

            {!editing && (
              <div className="field">
                <label htmlFor="su-length">Short Code Length (min 4)</label>
                <input
                  id="su-length"
                  type="number"
                  min="4"
                  max="64"
                  className="input"
                  value={shortCodeLength}
                  onChange={(e) => setShortCodeLength(e.target.value)}
                  placeholder="Default (5)"
                />
              </div>
            )}

            <div className="checkbox-row">
              <label className="checkbox">
                <input
                  type="checkbox"
                  checked={crawlable}
                  onChange={(e) => setCrawlable(e.target.checked)}
                />
                <span>Crawlable (robots.txt)</span>
              </label>
              <label className="checkbox">
                <input
                  type="checkbox"
                  checked={forwardQuery}
                  onChange={(e) => setForwardQuery(e.target.checked)}
                />
                <span>Forward query params</span>
              </label>
              {!editing && (
                <label className="checkbox">
                  <input
                    type="checkbox"
                    checked={findIfExists}
                    onChange={(e) => setFindIfExists(e.target.checked)}
                  />
                  <span>Find if exists</span>
                </label>
              )}
            </div>
          </div>
        )}
      </form>
    </Modal>
  );
}
