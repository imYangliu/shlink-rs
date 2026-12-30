import { useState, type ReactNode } from 'react';
import { useAuth } from '../context/AuthContext';
import { useRouter, type RoutePath } from '../router';
import { maskApiKey } from '../utils/format';
import {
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
  { path: '/visits', label: 'Visits Analytics', icon: (p) => <ChartIcon {...p} /> },
  { path: '/api-keys', label: 'API Keys & Auth', icon: (p) => <KeyIcon {...p} /> },
  { path: '/server', label: 'Server & Mercure', icon: (p) => <ServerIcon {...p} /> },
];

export function Layout({ children }: { children: ReactNode }) {
  const { path, adminBase, navigate } = useRouter();
  const {
    activeProfile,
    profiles,
    health,
    healthError,
    refreshHealth,
    switchProfile,
    logout,
  } = useAuth();
  const [sidebarOpen, setSidebarOpen] = useState(false);

  const buildHref = (target: RoutePath) =>
    target === '/' ? `${adminBase || ''}/` : `${adminBase}${target}`;

  const healthOk = health?.status === 'pass';

  return (
    <div className="app-shell">
      {sidebarOpen && (
        <div className="sidebar-overlay" onClick={() => setSidebarOpen(false)} />
      )}
      <aside className={`sidebar ${sidebarOpen ? 'open' : ''}`}>
        <div className="brand">
          <div className="brand-mark">S</div>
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
              <div className="session-label">{activeProfile.label}</div>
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
              <div className="session-label">Not connected</div>
              <div className="muted-text text-xs">Enter an API key to manage links</div>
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
          </div>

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
                  ? `API ${health.status.toUpperCase()} · v${health.version}`
                  : healthError
                    ? 'API Unreachable'
                    : 'Checking health...'}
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
