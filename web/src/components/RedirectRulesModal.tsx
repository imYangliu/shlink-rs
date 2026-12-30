import { useEffect, useState } from 'react';
import type { ShlinkApiClient } from '../api/client';
import type {
  RedirectCondition,
  RedirectConditionType,
  SetShortUrlRedirectRule,
  ShortUrl,
} from '../api/types';
import {
  formatApiError,
  isoToLocalInputValue,
  localInputValueToIso,
} from '../utils/format';
import { PlusIcon, TrashIcon } from './Icons';
import { Modal } from './Modal';
import { useToast } from './Toast';

interface RedirectRulesModalProps {
  open: boolean;
  client: ShlinkApiClient;
  shortUrl: ShortUrl | null;
  onClose: () => void;
  onUpdated: () => void;
}

const CONDITION_TYPES: {
  value: RedirectConditionType;
  label: string;
  needsKey: boolean;
  needsValue: boolean;
  placeholder?: string;
}[] = [
  { value: 'device', label: 'Device', needsKey: false, needsValue: true },
  { value: 'browser', label: 'Browser', needsKey: false, needsValue: true },
  { value: 'language', label: 'Accept-Language', needsKey: false, needsValue: true, placeholder: 'en-US or fr' },
  { value: 'query-param', label: 'Query Param (key = value)', needsKey: true, needsValue: true },
  { value: 'any-value-query-param', label: 'Query Param (any value)', needsKey: true, needsValue: false },
  { value: 'valueless-query-param', label: 'Query Param (valueless)', needsKey: true, needsValue: false },
  { value: 'ip-address', label: 'IP Address / CIDR / Wildcard', needsKey: false, needsValue: true, placeholder: '192.168.1.0/24 or 11.22.*.*' },
  { value: 'geolocation-country-code', label: 'Country Code (ISO 2-letter)', needsKey: false, needsValue: true, placeholder: 'US' },
  { value: 'geolocation-city-name', label: 'City Name', needsKey: false, needsValue: true, placeholder: 'Madrid' },
  { value: 'before-date', label: 'Before Date', needsKey: false, needsValue: true },
  { value: 'after-date', label: 'After Date', needsKey: false, needsValue: true },
];

const DEVICE_OPTIONS = ['android', 'ios', 'mobile', 'windows', 'macos', 'linux', 'chromeos', 'desktop'];
const BROWSER_OPTIONS = ['chrome', 'firefox', 'edge', 'safari', 'opera', 'android_browser'];

function createDefaultCondition(type: RedirectConditionType = 'device'): RedirectCondition {
  switch (type) {
    case 'device':
      return { type, matchKey: null, matchValue: 'android' };
    case 'browser':
      return { type, matchKey: null, matchValue: 'chrome' };
    case 'any-value-query-param':
    case 'valueless-query-param':
      return { type, matchKey: '', matchValue: null };
    case 'query-param':
      return { type, matchKey: '', matchValue: '' };
    case 'before-date':
    case 'after-date':
      return { type, matchKey: null, matchValue: new Date().toISOString() };
    default:
      return { type, matchKey: null, matchValue: '' };
  }
}

export function RedirectRulesModal({
  open,
  client,
  shortUrl,
  onClose,
  onUpdated,
}: RedirectRulesModalProps) {
  const { notify } = useToast();
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [defaultLongUrl, setDefaultLongUrl] = useState('');
  const [loaded, setLoaded] = useState<typeof shortUrl>(null);
  const [rules, setRules] = useState<SetShortUrlRedirectRule[]>([]);

  useEffect(() => {
    setLoaded(null);
    setRules([]);
    if (!open || !shortUrl) return;
    let cancelled = false;
    setLoading(true);
    setError(null);
    client
      .getRedirectRules(shortUrl.shortCode, shortUrl.domain)
      .then((res) => {
        if (cancelled) return;
        setLoaded(shortUrl);
        setDefaultLongUrl(res.defaultLongUrl);
        setRules(
          res.redirectRules.map((r) => ({
            longUrl: r.longUrl,
            conditions: r.conditions.map((c) => ({ ...c })),
          })),
        );
      })
      .catch((err) => {
        if (!cancelled) setError(formatApiError(err));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [open, shortUrl, client]);

  if (!shortUrl) return null;

  const addRule = () => {
    setRules((prev) => [
      ...prev,
      {
        longUrl: defaultLongUrl || shortUrl.longUrl,
        conditions: [createDefaultCondition('device')],
      },
    ]);
  };

  const removeRule = (index: number) => {
    setRules((prev) => prev.filter((_, i) => i !== index));
  };

  const moveRule = (index: number, delta: -1 | 1) => {
    const target = index + delta;
    if (target < 0 || target >= rules.length) return;
    setRules((prev) => {
      const next = [...prev];
      const [item] = next.splice(index, 1);
      next.splice(target, 0, item);
      return next;
    });
  };

  const updateRuleLongUrl = (index: number, longUrl: string) => {
    setRules((prev) => prev.map((r, i) => (i === index ? { ...r, longUrl } : r)));
  };

  const addCondition = (ruleIdx: number) => {
    setRules((prev) =>
      prev.map((r, i) =>
        i === ruleIdx
          ? { ...r, conditions: [...r.conditions, createDefaultCondition('language')] }
          : r,
      ),
    );
  };

  const removeCondition = (ruleIdx: number, condIdx: number) => {
    setRules((prev) =>
      prev.map((r, i) =>
        i === ruleIdx
          ? { ...r, conditions: r.conditions.filter((_, ci) => ci !== condIdx) }
          : r,
      ),
    );
  };

  const updateCondition = (
    ruleIdx: number,
    condIdx: number,
    patch: Partial<RedirectCondition>,
  ) => {
    setRules((prev) =>
      prev.map((r, i) =>
        i === ruleIdx
          ? {
              ...r,
              conditions: r.conditions.map((c, ci) => (ci === condIdx ? { ...c, ...patch } : c)),
            }
          : r,
      ),
    );
  };

  const changeConditionType = (ruleIdx: number, condIdx: number, type: RedirectConditionType) => {
    updateCondition(ruleIdx, condIdx, createDefaultCondition(type));
  };

  const handleSave = async () => {
    if (!open || loaded !== shortUrl || loading || saving) return;
    setError(null);
    for (let i = 0; i < rules.length; i += 1) {
      if (!rules[i].longUrl.trim()) {
        setError(`Rule #${i + 1} requires a destination Long URL.`);
        return;
      }
      if (rules[i].conditions.length === 0) {
        setError(`Rule #${i + 1} must have at least one condition.`);
        return;
      }
    }

    setSaving(true);
    try {
      await client.setRedirectRules(shortUrl.shortCode, rules, shortUrl.domain);
      notify('Redirect rules saved', 'success');
      onUpdated();
      onClose();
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
      size="xl"
      title={`Redirect Rules · ${shortUrl.shortCode}`}
      subtitle={`Default fallback URL: ${defaultLongUrl || shortUrl.longUrl}`}
      footer={
        <>
          <button type="button" className="btn btn-secondary" onClick={onClose} disabled={saving}>
            Cancel
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => void handleSave()}
            disabled={loaded !== shortUrl || loading || saving}
          >
            {saving ? 'Saving Rules...' : 'Save Redirect Rules'}
          </button>
        </>
      }
    >
      {error && <div className="alert alert-error mb-3">{error}</div>}

      {loading ? (
        <div className="loading-box">Loading redirect rules...</div>
      ) : (
        <div className="stack-md">
          <div className="rules-toolbar">
            <span className="muted-text text-sm">
              Rules are evaluated top-to-bottom by priority. All conditions inside a rule must match
              (AND).
            </span>
            <button type="button" className="btn btn-secondary btn-sm" onClick={addRule}>
              <PlusIcon />
              <span>Add Rule</span>
            </button>
          </div>

          {rules.length === 0 ? (
            <div className="empty-state-box">
              <p className="muted-text">No conditional redirect rules configured yet.</p>
              <button type="button" className="btn btn-primary btn-sm" onClick={addRule}>
                <PlusIcon />
                <span>Create First Rule</span>
              </button>
            </div>
          ) : (
            rules.map((rule, ruleIdx) => (
              <div key={ruleIdx} className="rule-card">
                <div className="rule-card-head">
                  <div className="rule-priority">Priority #{ruleIdx + 1}</div>
                  <div className="btn-row">
                    <button
                      type="button"
                      className="btn btn-secondary btn-xs"
                      disabled={ruleIdx === 0}
                      onClick={() => moveRule(ruleIdx, -1)}
                    >
                      ↑
                    </button>
                    <button
                      type="button"
                      className="btn btn-secondary btn-xs"
                      disabled={ruleIdx === rules.length - 1}
                      onClick={() => moveRule(ruleIdx, 1)}
                    >
                      ↓
                    </button>
                    <button
                      type="button"
                      className="btn btn-danger-ghost btn-xs"
                      onClick={() => removeRule(ruleIdx)}
                      title="Remove rule"
                    >
                      <TrashIcon />
                    </button>
                  </div>
                </div>

                <div className="field mt-2">
                  <label>Target Long URL *</label>
                  <input
                    type="url"
                    className="input input-sm"
                    value={rule.longUrl}
                    onChange={(e) => updateRuleLongUrl(ruleIdx, e.target.value)}
                    placeholder="https://example.com/special-destination"
                  />
                </div>

                <div className="conditions-list mt-3">
                  <div className="conditions-head">
                    <span className="text-xs muted-text">Conditions (ALL must match)</span>
                    <button
                      type="button"
                      className="btn btn-ghost btn-xs"
                      onClick={() => addCondition(ruleIdx)}
                    >
                      <PlusIcon />
                      <span>Add Condition</span>
                    </button>
                  </div>

                  {rule.conditions.map((cond, condIdx) => {
                    const meta =
                      CONDITION_TYPES.find((t) => t.value === cond.type) ?? CONDITION_TYPES[0];
                    return (
                      <div key={condIdx} className="condition-row">
                        <select
                          aria-label="Condition type"
                          className="input input-sm"
                          value={cond.type}
                          onChange={(e) =>
                            changeConditionType(
                              ruleIdx,
                              condIdx,
                              e.target.value as RedirectConditionType,
                            )
                          }
                        >
                          {CONDITION_TYPES.map((ct) => (
                            <option key={ct.value} value={ct.value}>
                              {ct.label}
                            </option>
                          ))}
                        </select>

                        {meta.needsKey && (
                          <input
                            type="text"
                            className="input input-sm"
                            aria-label="Match key"
                            value={cond.matchKey ?? ''}
                            onChange={(e) =>
                              updateCondition(ruleIdx, condIdx, { matchKey: e.target.value })
                            }
                            placeholder="Query param key (e.g. utm_source)"
                          />
                        )}

                        {meta.needsValue && cond.type === 'device' && (
                          <select
                            aria-label="Device type"
                            className="input input-sm"
                            value={cond.matchValue ?? 'android'}
                            onChange={(e) =>
                              updateCondition(ruleIdx, condIdx, { matchValue: e.target.value })
                            }
                          >
                            {DEVICE_OPTIONS.map((d) => (
                              <option key={d} value={d}>
                                {d}
                              </option>
                            ))}
                          </select>
                        )}

                        {meta.needsValue && cond.type === 'browser' && (
                          <select
                            aria-label="Browser type"
                            className="input input-sm"
                            value={cond.matchValue ?? 'chrome'}
                            onChange={(e) =>
                              updateCondition(ruleIdx, condIdx, { matchValue: e.target.value })
                            }
                          >
                            {BROWSER_OPTIONS.map((b) => (
                              <option key={b} value={b}>
                                {b}
                              </option>
                            ))}
                          </select>
                        )}

                        {meta.needsValue &&
                          (cond.type === 'before-date' || cond.type === 'after-date') && (
                            <input
                              type="datetime-local" step="1"
                              aria-label="Match date"
                              className="input input-sm"
                              value={isoToLocalInputValue(cond.matchValue)}
                              onChange={(e) =>
                                updateCondition(ruleIdx, condIdx, {
                                  matchValue: localInputValueToIso(e.target.value) ?? '',
                                })
                              }
                            />
                          )}

                        {meta.needsValue &&
                          cond.type !== 'device' &&
                          cond.type !== 'browser' &&
                          cond.type !== 'before-date' &&
                          cond.type !== 'after-date' && (
                            <input
                              type="text"
                              aria-label="Match value"
                              className="input input-sm"
                              value={cond.matchValue ?? ''}
                              onChange={(e) =>
                                updateCondition(ruleIdx, condIdx, { matchValue: e.target.value })
                              }
                              placeholder={meta.placeholder ?? 'Match value'}
                            />
                          )}

                        <button
                          type="button"
                          className="icon-btn"
                          disabled={rule.conditions.length <= 1}
                          onClick={() => removeCondition(ruleIdx, condIdx)}
                          aria-label="Remove condition"
                        >
                          <TrashIcon />
                        </button>
                      </div>
                    );
                  })}
                </div>
              </div>
            ))
          )}
        </div>
      )}
    </Modal>
  );
}
