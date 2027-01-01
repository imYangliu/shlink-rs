import { useState, type ReactNode } from 'react';
import { resolveServerBaseUrl } from '../api/client';
import { useAuth } from '../context/AuthContext';
import { ThemeToggle } from '../context/ThemeContext';
import { useRouter, type RoutePath } from '../router';
import { maskApiKey } from '../utils/format';
import {
  BrandLogoIcon,
  ChartIcon,
  DashboardIcon,
  GlobeIcon,
  KeyIcon,
  LinkIcon,
  MenuIcon,
  RefreshIcon,
  ServerIcon,
  TagIcon,
} from './Icons';

interface NavItem {
  path: RoutePath;
  label: string;
  icon: (props: { className?: string }) => ReactNode;
}

const NAV_ITEMS: NavItem[] = [
  { path: '/', label: 'Overview', icon: (p) => <DashboardIcon {...p} /> },
  { path: '/short-urls', label: 'Short URLs', icon: (p) => <LinkIcon {...p} /> },
  { path: '/tags', label: 'Tags', icon: (p) => <TagIcon {...p} /> },
  { path: '/domains', label: 'Domains', icon: (p) => <GlobeIcon {...p} /> },
  { path: '/visits', label: 'Visits', icon: (p) => <ChartIcon {...p} /> },
  { path: '/api-keys', label: 'API Keys', icon: (p) => <KeyIcon {...p} /> },
  { path: '/server', label: 'Server', icon: (p) => <ServerIcon {...p} /> },
];

export function Layout({ children }: { children: ReactNode }) {
  const { path, adminBase, navigate } = useRouter();
  const { activeProfile, profiles, health, healthError, refreshHealth, switchProfile, logout } =
    useAuth();
  const [sidebarOpen, setSidebarOpen] = useState(false);

  const buildHref = (target: RoutePath) =>
    target === '/' ? `${adminBase || ''}/` : `${adminBase}${target}`;

  const healthOk = health?.status === 'pass';
  const resolvedHost = (() => {
    const raw = activeProfile?.serverUrl || resolveServerBaseUrl('');
    if (!raw) return 'Same-origin';
    try {
      return new URL(raw).host;
    } catch {
      return raw;
    }
  })();

  const isGateMode = !activeProfile && path !== '/server';

  if (isGateMode) {
    return (
      <div className="gate-shell">
        <header className="gate-topbar">
          <a
            href={buildHref('/')}
            className="gate-brand"
            onClick={(e) => {
              if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
              e.preventDefault();
              navigate('/');
            }}
          >
            <span className="brand-mark">
              <BrandLogoIcon width={15} height={15} />
            </span>
            <span>Shlink-RS</span>
          </a>

          <div className="topbar-right">
            <button
              type="button"
              className={`health-pill ${healthOk ? 'ok' : healthError ? 'err' : 'warn'}`}
              onClick={() => void refreshHealth()}
              title="Click to refresh /rest/health"
            >
              <span className="health-dot" />
              <span>
                {health
                  ? `v${health.version}`
                  : healthError
                    ? 'No local API'
                    : 'Checking...'}
              </span>
              <RefreshIcon className="health-refresh" />
            </button>
            <button
              type="button"
              className="btn btn-ghost btn-xs"
              onClick={() => navigate('/server')}
            >
              Server
            </button>
            <ThemeToggle />
          </div>
        </header>

        <main className="gate-main">{children}</main>
      </div>
    );
  }

  return (
    <div className="app-shell">
      {sidebarOpen && (
        <div className="sidebar-overlay" onClick={() => setSidebarOpen(false)} />
      )}
      <aside className={`sidebar ${sidebarOpen ? 'open' : ''}`}>
        <div className="brand">
          <div className="brand-mark">
            <BrandLogoIcon width={15} height={15} />
          </div>
          <div>
            <div className="brand-name">Shlink-RS</div>
            <div className="brand-sub">Admin Console</div>
          </div>
        </div>

        <nav className="nav-list" aria-label="Main navigation">
          {NAV_ITEMS.map((item) => {
            const active = path === item.path;
            return (
              <a
                key={item.path}
                href={buildHref(item.path)}
                className={`nav-item ${active ? 'active' : ''}`}
                aria-current={active ? 'page' : undefined}
                onClick={(e) => {
                  if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
                  e.preventDefault();
                  navigate(item.path);
                  setSidebarOpen(false);
                }}
              >
                {item.icon({ className: 'nav-icon' })}
                <span>{item.label}</span>
              </a>
            );
          })}
        </nav>

        <div className="sidebar-footer">
          {activeProfile ? (
            <div className="session-box">
              <div className="session-head">
                <div className="session-label">{activeProfile.label}</div>
              </div>
              <div className="session-origin mono">{resolvedHost}</div>
              <div className="session-key mono">{maskApiKey(activeProfile.apiKey)}</div>
              {profiles.length > 1 && (
                <select
                  aria-label="Switch saved API key"
                  className="input input-sm mt-2"
                  value={activeProfile.id}
                  onChange={(e) => void switchProfile(e.target.value)}
                >
                  {profiles.map((p) => (
                    <option key={p.id} value={p.id}>
                      {p.label}
                    </option>
                  ))}
                </select>
              )}
              <div className="session-actions">
                <button
                  type="button"
                  className="btn btn-secondary btn-xs"
                  onClick={() => {
                    navigate('/api-keys');
                    setSidebarOpen(false);
                  }}
                >
                  Switch
                </button>
                <button
                  type="button"
                  className="btn btn-ghost btn-xs"
                  onClick={() => {
                    logout();
                    setSidebarOpen(false);
                  }}
                >
                  Log out
                </button>
              </div>
            </div>
          ) : (
            <div className="session-box">
              <div className="session-label">Disconnected</div>
              <div className="muted-text text-xs mt-1">Sign in with an API key</div>
              <button
                type="button"
                className="btn btn-primary btn-xs btn-block mt-2"
                onClick={() => {
                  navigate('/');
                  setSidebarOpen(false);
                }}
              >
                Connect
              </button>
            </div>
          )}
        </div>
      </aside>

      <div className="main-area">
        <header className="topbar">
          <div className="topbar-left">
            <button
              type="button"
              className="icon-btn mobile-menu-btn"
              onClick={() => setSidebarOpen((v) => !v)}
              aria-label="Toggle navigation menu"
            >
              <MenuIcon />
            </button>
            <div className="topbar-title">
              {NAV_ITEMS.find((i) => i.path === path)?.label ?? 'Shlink-RS Admin'}
            </div>
            {activeProfile && <span className="topbar-host mono">{resolvedHost}</span>}
          </div>

          <div className="topbar-right">
            <ThemeToggle />
            <button
              type="button"
              className={`health-pill ${healthOk ? 'ok' : healthError ? 'err' : 'warn'}`}
              onClick={() => void refreshHealth()}
              title="Click to refresh /rest/health"
            >
              <span className="health-dot" />
              <span>
                {health
                  ? `API ${health.status.toUpperCase()} · v${health.version}`
                  : healthError
                    ? 'API Unreachable'
                    : 'Checking...'}
              </span>
              <RefreshIcon className="health-refresh" />
            </button>
          </div>
        </header>

        <main className="page-content">{children}</main>
      </div>
    </div>
  );
}
