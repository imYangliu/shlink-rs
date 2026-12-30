import { Layout } from './components/Layout';
import { ToastProvider } from './components/Toast';
import { AuthProvider, useAuth } from './context/AuthContext';
import { ApiKeysPage } from './pages/ApiKeysPage';
import { DashboardPage } from './pages/DashboardPage';
import { DomainsPage } from './pages/DomainsPage';
import { ServerInfoPage } from './pages/ServerInfoPage';
import { ShortUrlsPage } from './pages/ShortUrlsPage';
import { TagsPage } from './pages/TagsPage';
import { VisitsPage } from './pages/VisitsPage';
import { RouterProvider, useRouter } from './router';

function ActiveRouteView() {
  const { path } = useRouter();
  const { client, activeProfile } = useAuth();

  if (!client || !activeProfile) {
    if (path === '/server') {
      return <ServerInfoPage />;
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
  const {activeProfile} = useAuth();
  return <ActiveRouteView key={activeProfile?.id ?? 'guest'} />;
}

export function App() {
  return (
    <RouterProvider>
      <ToastProvider>
        <AuthProvider>
          <Layout>
            <ProfileView />
          </Layout>
        </AuthProvider>
      </ToastProvider>
    </RouterProvider>
  );
}
