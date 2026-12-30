import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from 'react';
import { detectAdminBasePath } from './api/client';

export type RoutePath =
  | '/'
  | '/short-urls'
  | '/tags'
  | '/domains'
  | '/visits'
  | '/api-keys'
  | '/server';

const VALID_ROUTES = new Set<string>([
  '/',
  '/short-urls',
  '/tags',
  '/domains',
  '/visits',
  '/api-keys',
  '/server',
]);

interface RouterLocation {
  path: RoutePath;
  search: string;
  query: URLSearchParams;
}

interface RouterContextValue extends RouterLocation {
  adminBase: string;
  navigate: (to: string, options?: { replace?: boolean }) => void;
}

const RouterContext = createContext<RouterContextValue | null>(null);

function parseLocation(adminBase: string): RouterLocation {
  // Support optional hash-based deep link fallback like #/short-urls?tag=foo
  const hash = window.location.hash;
  if (hash.startsWith('#/')) {
    const raw = hash.slice(1);
    const qIdx = raw.indexOf('?');
    const rawPath = qIdx >= 0 ? raw.slice(0, qIdx) : raw;
    const search = qIdx >= 0 ? raw.slice(qIdx) : '';
    const normalized = rawPath.length > 1 ? rawPath.replace(/\/+$/, '') : rawPath;
    const path = (VALID_ROUTES.has(normalized) ? normalized : '/') as RoutePath;
    return { path, search, query: new URLSearchParams(search) };
  }

  let rel = window.location.pathname;
  if (adminBase && rel.startsWith(adminBase)) {
    rel = rel.slice(adminBase.length);
  }
  if (!rel || rel === '') {
    rel = '/';
  }
  if (rel.length > 1) {
    rel = rel.replace(/\/+$/, '');
  }
  const path = (VALID_ROUTES.has(rel) ? rel : '/') as RoutePath;
  const search = window.location.search;
  return { path, search, query: new URLSearchParams(search) };
}

export function RouterProvider({ children }: { children: ReactNode }) {
  const adminBase = useMemo(() => detectAdminBasePath(), []);
  const [location, setLocation] = useState<RouterLocation>(() => parseLocation(adminBase));

  useEffect(() => {
    const onPopState = () => setLocation(parseLocation(adminBase));
    window.addEventListener('popstate', onPopState);
    window.addEventListener('hashchange', onPopState);
    return () => {
      window.removeEventListener('popstate', onPopState);
      window.removeEventListener('hashchange', onPopState);
    };
  }, [adminBase]);

  const navigate = useCallback(
    (to: string, options: { replace?: boolean } = {}) => {
      const qIdx = to.indexOf('?');
      const rawPath = qIdx >= 0 ? to.slice(0, qIdx) : to;
      const search = qIdx >= 0 ? to.slice(qIdx) : '';
      const cleanPath = rawPath.startsWith('/') ? rawPath : `/${rawPath}`;
      const normalized = cleanPath.length > 1 ? cleanPath.replace(/\/+$/, '') : cleanPath;

      // Always keep URLs at single-segment paths under `${adminBase}/...` so relative `./assets/*` works on reload
      const targetUrl =
        normalized === '/'
          ? `${adminBase || ''}/${search}`
          : `${adminBase}${normalized}${search}`;

      if (options.replace) {
        window.history.replaceState(null, '', targetUrl);
      } else {
        window.history.pushState(null, '', targetUrl);
      }
      setLocation(parseLocation(adminBase));
    },
    [adminBase],
  );

  const value = useMemo<RouterContextValue>(
    () => ({
      ...location,
      adminBase,
      navigate,
    }),
    [location, adminBase, navigate],
  );

  return <RouterContext.Provider value={value}>{children}</RouterContext.Provider>;
}

export function useRouter(): RouterContextValue {
  const ctx = useContext(RouterContext);
  if (!ctx) {
    throw new Error('useRouter must be used inside RouterProvider');
  }
  return ctx;
}
