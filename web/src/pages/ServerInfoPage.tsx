import { useCallback, useEffect, useState } from 'react';
import { ShlinkApiError } from '../api/client';
import type { MercureInfoResponse } from '../api/types';
import { CopyIcon, ExternalIcon, RefreshIcon } from '../components/Icons';
import { useToast } from '../components/Toast';
import { useAuth } from '../context/AuthContext';
import { copyToClipboard, formatApiError, formatDateTime } from '../utils/format';

export function ServerInfoPage() {
  const { client, health, healthError, refreshHealth } = useAuth();
  const { notify } = useToast();

  const [mercureInfo, setMercureInfo] = useState<MercureInfoResponse | null>(null);
  const [mercureNotConfigured, setMercureNotConfigured] = useState(false);
  const [mercureError, setMercureError] = useState<string | null>(null);
  const [loadingMercure, setLoadingMercure] = useState(false);
  const [showToken, setShowToken] = useState(false);

  const loadInfo = useCallback(async () => {
    if (!client) {
      await refreshHealth();
      return;
    }
    setLoadingMercure(true);
    setMercureError(null);
    setMercureNotConfigured(false);
    const [, mercureResult] = await Promise.all([
      refreshHealth(),
      client
        .getMercureInfo()
        .then((info) => ({ ok: true as const, info }))
        .catch((err) => ({ ok: false as const, err })),
    ]);

    if (mercureResult.ok) {
      setMercureInfo(mercureResult.info);
    } else {
      setMercureInfo(null);
      const { err } = mercureResult;
      if (
        err instanceof ShlinkApiError &&
        (err.status === 501 || err.errorCode === 'mercure-not-configured')
      ) {
        setMercureNotConfigured(true);
      } else {
        setMercureError(formatApiError(err));
      }
    }
    setLoadingMercure(false);
  }, [client, refreshHealth]);

  useEffect(() => {
    void loadInfo();
  }, [loadInfo]);

  const tokenValue = mercureInfo?.token ?? mercureInfo?.jwt ?? '';

  return (
    <div className="stack-lg">
      <div className="page-head">
        <div>
          <h1>Server Info &amp; Integrations</h1>
          <p className="muted-text text-sm">
            Health diagnostics, Mercure real-time updates status, and REST API compatibility info.
          </p>
        </div>
        <button
          type="button"
          className="btn btn-secondary btn-sm"
          onClick={() => void loadInfo()}
          disabled={loadingMercure}
        >
          <RefreshIcon />
          <span>Refresh Status</span>
        </button>
      </div>

      <div className="grid-2">
        <section className="card">
          <div className="card-header">
            <div>
              <h2>Health Check</h2>
              <p className="muted-text text-sm">
                Response from <code>GET /rest/health</code>
              </p>
            </div>
            <span className={`badge ${health?.status === 'pass' ? 'badge-ok' : 'badge-warn'}`}>
              {health?.status?.toUpperCase() ?? 'UNKNOWN'}
            </span>
          </div>

          {healthError && <div className="alert alert-error mb-3">{healthError}</div>}

          <div className="kv-list">
            <div className="kv-row">
              <span className="kv-key">Status</span>
              <span className="kv-val mono">{health?.status ?? 'unavailable'}</span>
            </div>
            <div className="kv-row">
              <span className="kv-key">Version</span>
              <span className="kv-val mono">{health?.version ?? '—'}</span>
            </div>
            {health?.links?.about && (
              <div className="kv-row">
                <span className="kv-key">About</span>
                <span className="kv-val">
                  <a href={health.links.about} target="_blank" rel="noreferrer">
                    {health.links.about}
                  </a>
                </span>
              </div>
            )}
            {health?.links?.project && (
              <div className="kv-row">
                <span className="kv-key">Project</span>
                <span className="kv-val">
                  <a href={health.links.project} target="_blank" rel="noreferrer">
                    {health.links.project}
                  </a>
                </span>
              </div>
            )}
          </div>
        </section>

        <section className="card">
          <div className="card-header">
            <div>
              <h2>Mercure Real-Time Updates</h2>
              <p className="muted-text text-sm">
                Response from <code>GET /rest/v3/mercure-info</code>
              </p>
            </div>
            <span
              className={`badge ${
                mercureInfo ? 'badge-ok' : mercureNotConfigured ? 'badge-neutral' : 'badge-warn'
              }`}
            >
              {loadingMercure
                ? 'Checking...'
                : mercureInfo
                  ? 'Configured'
                  : mercureNotConfigured
                    ? 'Not Configured (501)'
                    : 'Error'}
            </span>
          </div>

          {mercureNotConfigured && (
            <div className="alert alert-info">
              Mercure integration is not enabled on this server (<code>501 mercure-not-configured</code>).
              Set <code>MERCURE_PUBLIC_HUB_URL</code> and <code>MERCURE_JWT_SECRET</code> to enable
              real-time updates.
            </div>
          )}

          {mercureError && <div className="alert alert-error">{mercureError}</div>}

          {mercureInfo && (
            <div className="kv-list">
              <div className="kv-row">
                <span className="kv-key">Hub URL</span>
                <span className="kv-val mono break-all">{mercureInfo.mercureHubUrl}</span>
              </div>
              <div className="kv-row">
                <span className="kv-key">Version</span>
                <span className="kv-val mono">{mercureInfo.version}</span>
              </div>
              <div className="kv-row">
                <span className="kv-key">JWT Expiration</span>
                <span className="kv-val">{formatDateTime(mercureInfo.jwtExpiration)}</span>
              </div>
              <div className="kv-row">
                <span className="kv-key">Subscriber JWT</span>
                <span className="kv-val">
                  <div className="btn-row">
                    <code className="mono text-xs break-all">
                      {showToken
                        ? tokenValue
                        : tokenValue
                          ? `${tokenValue.slice(0, 18)}••••••••`
                          : '—'}
                    </code>
                    {tokenValue && (
                      <>
                        <button
                          type="button"
                          className="btn btn-secondary btn-xs"
                          onClick={() => setShowToken((s) => !s)}
                        >
                          {showToken ? 'Hide' : 'Show'}
                        </button>
                        <button
                          type="button"
                          className="btn btn-secondary btn-xs"
                          onClick={() =>
                            void copyToClipboard(tokenValue).then((ok) =>
                              notify(ok ? 'JWT copied' : 'Copy failed', ok ? 'success' : 'error'),
                            )
                          }
                        >
                          <CopyIcon />
                        </button>
                      </>
                    )}
                  </div>
                </span>
              </div>
            </div>
          )}
        </section>
      </div>

      <section className="card">
        <div className="card-header">
          <div>
            <h2>External Client Compatibility</h2>
            <p className="muted-text text-sm">
              Shlink-RS implements the official Shlink REST API v1/v2/v3 contract.
            </p>
          </div>
          <a
            href="https://app.getshlink.org"
            target="_blank"
            rel="noreferrer"
            className="btn btn-secondary btn-sm"
          >
            <ExternalIcon />
            <span>Open Official shlink-web-client</span>
          </a>
        </div>
        <p className="muted-text text-sm">
          Point the official <code>shlink-web-client</code> at{' '}
          <code>{client?.baseUrl || window.location.origin}</code> with your <code>X-Api-Key</code>{' '}
          to use any standard Shlink client alongside this Web UI console.
        </p>
      </section>
    </div>
  );
}
