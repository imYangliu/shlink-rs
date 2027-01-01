import { Suspense, lazy } from 'react';
import { Layout } from './components/Layout';
import { ToastProvider } from './components/Toast';
import { AuthProvider, useAuth } from './context/AuthContext';
import { ThemeProvider } from './context/ThemeContext';
import { ApiKeysPage } from './pages/ApiKeysPage';
import { DashboardPage } from './pages/DashboardPage';
import { RouterProvider, useRouter } from './router';

const ShortUrlsPage = lazy(() =>
  import('./pages/ShortUrlsPage').then((m) => ({ default: m.ShortUrlsPage })),
);
const TagsPage = lazy(() => import('./pages/TagsPage').then((m) => ({ default: m.TagsPage })));
const DomainsPage = lazy(() =>
  import('./pages/DomainsPage').then((m) => ({ default: m.DomainsPage })),
);
const VisitsPage = lazy(() =>
  import('./pages/VisitsPage').then((m) => ({ default: m.VisitsPage })),
);
const ServerInfoPage = lazy(() =>
  import('./pages/ServerInfoPage').then((m) => ({ default: m.ServerInfoPage })),
);

function PageSkeleton() {
  return (
    <div className="page-skeleton" aria-busy="true" aria-label="Loading view">
      <div className="skeleton-line" style={{ width: '28%', height: 24 }} />
      <div className="skeleton-line" style={{ width: '46%', height: 14 }} />
      <div className="skeleton-card" />
      <div className="skeleton-card" style={{ height: 240 }} />
    </div>
  );
}

function ActiveRouteView() {
  const { path } = useRouter();
  const { client, activeProfile } = useAuth();

  if (!client || !activeProfile) {
    if (path === '/server') {
      return (
        <Suspense fallback={<PageSkeleton />}>
          <ServerInfoPage />
        </Suspense>
      );
    }
    return <ApiKeysPage isLoginGate={path !== '/api-keys'} />;
  }

  switch (path) {
    case '/':
      return <DashboardPage />;
    case '/short-urls':
      return <ShortUrlsPage />;
    case '/tags':
      return <TagsPage />;
    case '/domains':
      return <DomainsPage />;
    case '/visits':
      return <VisitsPage />;
    case '/api-keys':
      return <ApiKeysPage />;
    case '/server':
      return <ServerInfoPage />;
    default:
      return <DashboardPage />;
  }
}

function ProfileView() {
  const { activeProfile } = useAuth();
  return (
    <Suspense fallback={<PageSkeleton />}>
      <ActiveRouteView key={activeProfile?.id ?? 'guest'} />
    </Suspense>
  );
}

export function App() {
  return (
    <ThemeProvider>
      <RouterProvider>
        <ToastProvider>
          <AuthProvider>
            <Layout>
              <ProfileView />
            </Layout>
          </AuthProvider>
        </ToastProvider>
      </RouterProvider>
    </ThemeProvider>
  );
}
