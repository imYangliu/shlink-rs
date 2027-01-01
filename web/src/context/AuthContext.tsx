import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react';
import { ShlinkApiClient, ShlinkApiError, resolveServerBaseUrl } from '../api/client';
import type { ConnectionProfile, HealthResponse, KeyScopeReport } from '../api/types';

const STORAGE_PROFILES_KEY = 'shlink_rs_admin_profiles_v1';
const STORAGE_ACTIVE_ID_KEY = 'shlink_rs_admin_active_profile_v1';

interface StoredState {
  profiles: ConnectionProfile[];
  activeId: string | null;
}

function loadStoredState(): StoredState {
  try {
    window.localStorage.removeItem(STORAGE_PROFILES_KEY);
    window.localStorage.removeItem(STORAGE_ACTIVE_ID_KEY);
    return {profiles: [], activeId: null};
  } catch {
    return { profiles: [], activeId: null };
  }
}

interface AuthContextValue {
  profiles: ConnectionProfile[];
  activeProfile: ConnectionProfile | null;
  client: ShlinkApiClient | null;
  health: HealthResponse | null;
  healthError: string | null;
  validating: boolean;
  authError: string | null;
  scopeReport: KeyScopeReport | null;
  refreshHealth: () => Promise<void>;
  connect: (input: { apiKey: string; serverUrl?: string; label?: string }) => Promise<void>;
  switchProfile: (id: string) => Promise<void>;
  removeProfile: (id: string) => void;
  logout: () => void;
  inspectKeyScope: (probeTagWrite?: boolean) => Promise<KeyScopeReport | null>;
}

const AuthContext = createContext<AuthContextValue | null>(null);

export function AuthProvider({ children }: { children: ReactNode }) {
  const initial = useMemo(() => loadStoredState(), []);
  const [profiles, setProfiles] = useState<ConnectionProfile[]>(initial.profiles);
  const [activeId, setActiveId] = useState<string | null>(initial.activeId);
  const [health, setHealth] = useState<HealthResponse | null>(null);
  const [healthError, setHealthError] = useState<string | null>(null);
  const [validating, setValidating] = useState<boolean>(false);
  const [authError, setAuthError] = useState<string | null>(null);
  const [scopeReport, setScopeReport] = useState<KeyScopeReport | null>(null);

  const activeProfile = useMemo(
    () => profiles.find((p) => p.id === activeId) ?? null,
    [profiles, activeId],
  );

  const client = useMemo(() => {
    if (!activeProfile) return null;
    return new ShlinkApiClient(activeProfile.apiKey, activeProfile.serverUrl);
  }, [activeProfile]);

  const loginAttempt = useRef(0);
  const current = useRef(client);
  current.current = client;
  const refreshHealth = useCallback(async () => {
    const serverUrl = activeProfile?.serverUrl ?? '';
    const healthClient = new ShlinkApiClient('', serverUrl);
    try {
      const h = await healthClient.getHealth();
      if (current.current !== client) return;
      setHealth(h);
      setHealthError(null);
    } catch (err) {
      if (current.current !== client) return;
      setHealthError(err instanceof Error ? err.message : 'Unable to reach /rest/health');
    }
  }, [activeProfile?.serverUrl, client]);

  const runScopeInspection = useCallback(
    async (targetClient: ShlinkApiClient, probeTagWrite = false): Promise<KeyScopeReport> => {
      // Run health check, API key validation, visits, domains, and optional tag probe concurrently
      const healthPromise = targetClient
        .getHealth()
        .then((h) => {
          if (targetClient === current.current) {
            setHealth(h);
            setHealthError(null);
          }
          return h;
        })
        .catch((err) => {
          if (targetClient === current.current) {
            setHealthError(err instanceof Error ? err.message : 'Health check failed');
          }
          return null;
        });

      const tagProbePromise = probeTagWrite
        ? targetClient.probeTagWritePermission().catch(() => null)
        : Promise.resolve(null);

      const [currentHealth, , visitsRes, domainsRes, tagWriteAllowed] = await Promise.all([
        healthPromise,
        targetClient.listShortUrls({ itemsPerPage: 1 }),
        targetClient.getGlobalVisits(),
        targetClient.listDomains(),
        tagProbePromise,
      ]);

      const domainItems = domainsRes.domains.data;
      const accessibleDomains = domainItems.map((d) => d.domain);
      const hasDefaultDomainAccess = domainItems.some((d) => d.isDefault);
      const orphanTotal = visitsRes.visits.orphanVisits.total;
      const nonOrphanTotal = visitsRes.visits.nonOrphanVisits.total;

      const hints: string[] = [];
      if (tagWriteAllowed === true) {
        hints.push('Tag write access verified');
      } else if (tagWriteAllowed === false) {
        hints.push('Restricted role (AUTHORED_SHORT_URLS or DOMAIN_SPECIFIC — tag edits forbidden)');
      } else {
        hints.push('Authenticated API key');
      }
      if (!hasDefaultDomainAccess && domainItems.length === 1) {
        hints.push(`Domain-scoped (${domainItems[0].domain})`);
      }

      const report: KeyScopeReport = {
        authenticated: true,
        health: currentHealth,
        domainsCount: domainItems.length,
        accessibleDomains,
        hasDefaultDomainAccess,
        orphanVisitsVisible: orphanTotal > 0,
        orphanVisitsTotal: orphanTotal,
        nonOrphanVisitsTotal: nonOrphanTotal,
        tagWriteAllowed,
        inferredRoleSummary: hints.join(' · '),
      };
      return report;
    },
    [],
  );

  useEffect(() => {
    void refreshHealth();
  }, [refreshHealth]);

  useEffect(() => {
    if (!client) {
      setScopeReport(null);
      return;
    }
    let cancelled = false;
    setValidating(true);
    setAuthError(null);
    setScopeReport(null);
    runScopeInspection(client, false).then(report => { if (!cancelled) setScopeReport(report); })
      .catch((err) => {
        if (cancelled) return;
        if (err instanceof ShlinkApiError && err.status === 401) {
          setAuthError('Stored API key was rejected (401 Invalid API key). Please sign in again.');
          setScopeReport(null);
        } else {
          setAuthError(err instanceof Error ? err.message : 'Failed to validate API key');
        }
      })
      .finally(() => {
        if (!cancelled) setValidating(false);
      });
    return () => {
      cancelled = true;
      queueMicrotask(() => { if (client !== current.current) client.abort(); });
    };
  }, [client, runScopeInspection]);

  const connect = useCallback(
    async (input: { apiKey: string; serverUrl?: string; label?: string }) => {
      const apiKey = input.apiKey.trim();
      const serverUrl = (input.serverUrl ?? '').trim().replace(/\/+$/, '');
      if (!apiKey) {
        throw new Error('API key is required');
      }

      const attempt = ++loginAttempt.current;
      setValidating(true);
      setAuthError(null);
      try {
        const testClient = new ShlinkApiClient(apiKey, serverUrl);
        await runScopeInspection(testClient, true);
        if (attempt !== loginAttempt.current) return;

        const resolvedLabel =
          input.label?.trim() ||
          (serverUrl ? new URL(serverUrl).host : `Same-origin (${resolveServerBaseUrl('') || '/'})`);

        const now = new Date().toISOString();
        setProfiles((prev) => {
          const existing = prev.find(
            (p) => p.apiKey === apiKey && p.serverUrl === serverUrl,
          );
          let nextProfiles: ConnectionProfile[];
          let nextActiveId: string;
          if (existing) {
            nextActiveId = existing.id;
            nextProfiles = prev.map((p) =>
              p.id === existing.id
                ? { ...p, label: input.label?.trim() || p.label, lastValidatedAt: now }
                : p,
            );
          } else {
            nextActiveId = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}`;
            nextProfiles = [
              {
                id: nextActiveId,
                label: resolvedLabel,
                apiKey,
                serverUrl,
                lastValidatedAt: now,
              },
              ...prev,
            ];
          }
          setActiveId(nextActiveId);
          return nextProfiles;
        });
      } catch (err) {
        if (attempt !== loginAttempt.current) return;
        const message =
          err instanceof ShlinkApiError
            ? err.status === 401
              ? 'Invalid API key (401). Check your X-Api-Key or generate one with `shlink-rs api-key:generate`.'
              : err.message
            : err instanceof Error
              ? err.message
              : 'Connection failed';
        setAuthError(message);
        throw new Error(message);
      } finally {
        if (attempt === loginAttempt.current) setValidating(false);
      }
    },
    [runScopeInspection],
  );

  const switchProfile = useCallback(
    async (id: string) => {
      const target = profiles.find((p) => p.id === id);
      if (!target) return;
      loginAttempt.current++;
      setActiveId(id);
    },
    [profiles],
  );

  const removeProfile = useCallback(
    (id: string) => {
      setProfiles((prev) => {
        const next = prev.filter((p) => p.id !== id);
        const nextActive = activeId === id ? (next[0]?.id ?? null) : activeId;
        setActiveId(nextActive);
        return next;
      });
    },
    [activeId],
  );

  const logout = useCallback(() => {
    loginAttempt.current++;
    setValidating(false);
    setProfiles([]);
    setActiveId(null);
    setScopeReport(null);
    setAuthError(null);
  }, []);

  const inspectKeyScope = useCallback(
    async (probeTagWrite = true): Promise<KeyScopeReport | null> => {
      if (!client) return null;
      const report = await runScopeInspection(client, probeTagWrite);
      if (!client.signal.aborted) setScopeReport(report);
      return report;
    },
    [client, runScopeInspection],
  );

  const value = useMemo<AuthContextValue>(
    () => ({
      profiles,
      activeProfile,
      client,
      health,
      healthError,
      validating,
      authError,
      scopeReport,
      refreshHealth,
      connect,
      switchProfile,
      removeProfile,
      logout,
      inspectKeyScope,
    }),
    [
      profiles,
      activeProfile,
      client,
      health,
      healthError,
      validating,
      authError,
      scopeReport,
      refreshHealth,
      connect,
      switchProfile,
      removeProfile,
      logout,
      inspectKeyScope,
    ],
  );

  return <AuthContext.Provider value={value}>{children}</AuthContext.Provider>;
}

export function useAuth(): AuthContextValue {
  const ctx = useContext(AuthContext);
  if (!ctx) {
    throw new Error('useAuth must be used inside AuthProvider');
  }
  return ctx;
}
