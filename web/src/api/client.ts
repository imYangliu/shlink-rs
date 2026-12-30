import type {
  DomainsResponse,
  GlobalVisitsResponse,
  HealthResponse,
  MercureInfoResponse,
  NotFoundRedirects,
  OrphanVisit,
  Paginated,
  ProblemDetails,
  QrCodeOptions,
  RedirectRulesResponse,
  SetDomainRedirectsPayload,
  SetShortUrlRedirectRule,
  ShortUrl,
  ShortUrlCreation,
  ShortUrlEdition,
  ShortUrlsListParams,
  TagInfo,
  TagsListParams,
  Visit,
  VisitsQueryParams,
} from './types';

export class ShlinkApiError extends Error {
  readonly status: number;
  readonly problem: ProblemDetails;

  constructor(status: number, problem: ProblemDetails, fallbackMessage?: string) {
    super(problem.detail || problem.title || fallbackMessage || `HTTP ${status}`);
    this.name = 'ShlinkApiError';
    this.status = status;
    this.problem = problem;
  }

  get errorCode(): string {
    const t = this.problem.type ?? '';
    const idx = t.lastIndexOf('/');
    return idx >= 0 ? t.slice(idx + 1) : t;
  }
}

export function detectAdminBasePath(pathname: string = window.location.pathname): string {
  const match = pathname.match(/^(.*\/admin)(?:\/.*)?$/);
  if (match) {
    return match[1];
  }
  return '';
}

export function resolveServerBaseUrl(serverUrl: string): string {
  const trimmed = serverUrl.trim().replace(/\/+$/, '');
  if (trimmed.length > 0) {
    return trimmed;
  }
  const adminBase = detectAdminBasePath();
  if (adminBase.endsWith('/admin')) {
    return adminBase.slice(0, -'/admin'.length);
  }
  return '';
}

export function encodeShortCodePath(shortCode: string): string {
  return shortCode
    .split('/')
    .map((segment) => encodeURIComponent(segment))
    .join('/');
}

function appendVisitsQuery(qs: URLSearchParams, params: VisitsQueryParams): void {
  if (params.page !== undefined) qs.set('page', String(params.page));
  if (params.itemsPerPage !== undefined) qs.set('itemsPerPage', String(params.itemsPerPage));
  if (params.startDate) qs.set('startDate', params.startDate);
  if (params.endDate) qs.set('endDate', params.endDate);
  if (params.excludeBots) qs.set('excludeBots', 'true');
  if (params.domain) qs.set('domain', params.domain);
  if (params.type) qs.set('type', params.type);
}

export class ShlinkApiClient {
  private readonly controller = new AbortController();
  readonly signal = this.controller.signal;
  abort() { this.controller.abort(); }
  readonly apiKey: string;
  readonly serverUrl: string;
  readonly baseUrl: string;

  constructor(apiKey: string, serverUrl = '') {
    this.apiKey = apiKey.trim();
    this.serverUrl = serverUrl.trim();
    this.baseUrl = resolveServerBaseUrl(this.serverUrl);
  }

  private async request<T>(
    path: string,
    init: RequestInit = {},
    options: { requireAuth?: boolean } = {},
  ): Promise<T> {
    const { requireAuth = true } = options;
    const headers = new Headers(init.headers);
    if (requireAuth && this.apiKey) {
      headers.set('X-Api-Key', this.apiKey);
    }
    if (init.body && !headers.has('Content-Type')) {
      headers.set('Content-Type', 'application/json');
    }
    headers.set('Accept', 'application/json, application/problem+json');

    const response = await fetch(`${this.baseUrl}${path}`, {
      ...init,
      signal: this.signal,
      redirect: "error",
      headers,
    });

    if (response.status === 204) {
      return undefined as T;
    }

    const contentType = response.headers.get('Content-Type') ?? '';
    const isJson =
      contentType.includes('application/json') ||
      contentType.includes('application/problem+json') ||
      contentType.includes('application/health+json');

    let parsed: unknown = null;
    if (isJson) {
      try {
        parsed = await response.json();
      } catch {
        parsed = null;
      }
    } else {
      const text = await response.text().catch(() => '');
      if (!response.ok) {
        throw new ShlinkApiError(
          response.status,
          { status: response.status, detail: text || response.statusText },
          text || response.statusText,
        );
      }
      return text as unknown as T;
    }

    if (!response.ok) {
      const problem = (parsed && typeof parsed === 'object' ? parsed : {}) as ProblemDetails;
      throw new ShlinkApiError(response.status, problem, response.statusText);
    }

    return parsed as T;
  }

  async getHealth(): Promise<HealthResponse> {
    const response = await fetch(`${this.baseUrl}/rest/health`, {
      headers: { Accept: 'application/json, application/health+json' },
    });
    const body = (await response.json().catch(() => null)) as HealthResponse | null;
    if (!body) {
      throw new ShlinkApiError(response.status, { status: response.status, detail: 'Invalid health payload' });
    }
    return body;
  }

  async getGlobalVisits(): Promise<GlobalVisitsResponse> {
    return this.request<GlobalVisitsResponse>('/rest/v3/visits');
  }

  async listShortUrls(params: ShortUrlsListParams = {}): Promise<{ shortUrls: Paginated<ShortUrl> }> {
    const qs = new URLSearchParams();
    if (params.page !== undefined) qs.set('page', String(params.page));
    if (params.itemsPerPage !== undefined) qs.set('itemsPerPage', String(params.itemsPerPage));
    if (params.searchTerm) qs.set('searchTerm', params.searchTerm);
    if (params.tags?.length) {
      for (const tag of params.tags) qs.append('tags[]', tag);
      if (params.tagsMode) qs.set('tagsMode', params.tagsMode);
    }
    if (params.excludeTags?.length) {
      for (const tag of params.excludeTags) qs.append('excludeTags[]', tag);
      if (params.excludeTagsMode) qs.set('excludeTagsMode', params.excludeTagsMode);
    }
    if (params.orderBy) qs.set('orderBy', params.orderBy);
    if (params.startDate) qs.set('startDate', params.startDate);
    if (params.endDate) qs.set('endDate', params.endDate);
    if (params.excludeMaxVisitsReached) qs.set('excludeMaxVisitsReached', 'true');
    if (params.excludePastValidUntil) qs.set('excludePastValidUntil', 'true');
    if (params.domain) qs.set('domain', params.domain);
    if (params.apiKeyName) qs.set('apiKeyName', params.apiKeyName);

    const query = qs.toString();
    return this.request<{ shortUrls: Paginated<ShortUrl> }>(
      `/rest/v3/short-urls${query ? `?${query}` : ''}`,
    );
  }

  async createShortUrl(payload: ShortUrlCreation): Promise<ShortUrl> {
    return this.request<ShortUrl>('/rest/v3/short-urls', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  }

  async getShortUrl(shortCode: string, domain?: string | null): Promise<ShortUrl> {
    const qs = new URLSearchParams();
    if (domain) qs.set('domain', domain);
    const query = qs.toString();
    return this.request<ShortUrl>(
      `/rest/v3/short-urls/${encodeShortCodePath(shortCode)}${query ? `?${query}` : ''}`,
    );
  }

  async editShortUrl(
    shortCode: string,
    payload: ShortUrlEdition,
    domain?: string | null,
  ): Promise<ShortUrl> {
    const qs = new URLSearchParams();
    if (domain) qs.set('domain', domain);
    const query = qs.toString();
    return this.request<ShortUrl>(
      `/rest/v3/short-urls/${encodeShortCodePath(shortCode)}${query ? `?${query}` : ''}`,
      {
        method: 'PATCH',
        body: JSON.stringify(payload),
      },
    );
  }

  async deleteShortUrl(shortCode: string, domain?: string | null): Promise<void> {
    const qs = new URLSearchParams();
    if (domain) qs.set('domain', domain);
    const query = qs.toString();
    return this.request<void>(
      `/rest/v3/short-urls/${encodeShortCodePath(shortCode)}${query ? `?${query}` : ''}`,
      { method: 'DELETE' },
    );
  }

  async getRedirectRules(shortCode: string, domain?: string | null): Promise<RedirectRulesResponse> {
    const qs = new URLSearchParams();
    if (domain) qs.set('domain', domain);
    const query = qs.toString();
    return this.request<RedirectRulesResponse>(
      `/rest/v3/short-urls/${encodeShortCodePath(shortCode)}/redirect-rules${query ? `?${query}` : ''}`,
    );
  }

  async setRedirectRules(
    shortCode: string,
    redirectRules: SetShortUrlRedirectRule[],
    domain?: string | null,
  ): Promise<RedirectRulesResponse> {
    const qs = new URLSearchParams();
    if (domain) qs.set('domain', domain);
    const query = qs.toString();
    return this.request<RedirectRulesResponse>(
      `/rest/v3/short-urls/${encodeShortCodePath(shortCode)}/redirect-rules${query ? `?${query}` : ''}`,
      {
        method: 'POST',
        body: JSON.stringify({ redirectRules }),
      },
    );
  }

  async getShortUrlVisits(
    shortCode: string,
    params: VisitsQueryParams = {},
  ): Promise<{ visits: Paginated<Visit> }> {
    const qs = new URLSearchParams();
    appendVisitsQuery(qs, params);
    const query = qs.toString();
    return this.request<{ visits: Paginated<Visit> }>(
      `/rest/v3/short-urls/${encodeShortCodePath(shortCode)}/visits${query ? `?${query}` : ''}`,
    );
  }

  async deleteShortUrlVisits(
    shortCode: string,
    domain?: string | null,
  ): Promise<{ deletedVisits: number }> {
    const qs = new URLSearchParams();
    if (domain) qs.set('domain', domain);
    const query = qs.toString();
    return this.request<{ deletedVisits: number }>(
      `/rest/v3/short-urls/${encodeShortCodePath(shortCode)}/visits${query ? `?${query}` : ''}`,
      { method: 'DELETE' },
    );
  }

  getQrCodeUrl(shortUrl: string, options: QrCodeOptions = {}): string {
    const qs = new URLSearchParams();
    if (options.size !== undefined) qs.set('size', String(options.size));
    if (options.margin !== undefined) qs.set('margin', String(options.margin));
    if (options.format) qs.set('format', options.format);
    if (options.errorCorrection) qs.set('errorCorrection', options.errorCorrection);
    if (options.roundBlockSize !== undefined) qs.set('roundBlockSize', String(options.roundBlockSize));
    if (options.color) qs.set('color', options.color);
    if (options.bgColor) qs.set('bgColor', options.bgColor);
    const query = qs.toString();

    const canonical = new URL(shortUrl, window.location.href);
    if (!['https:', 'http:'].includes(canonical.protocol)) return '';
    canonical.pathname = canonical.pathname.replace(/\/$/, '') + '/qr-code';
    canonical.search = query;
    canonical.hash = '';
    return canonical.href;
  }

  async listTagsStats(params: TagsListParams = {}): Promise<{ tags: Paginated<TagInfo> }> {
    const qs = new URLSearchParams();
    if (params.page !== undefined) qs.set('page', String(params.page));
    if (params.itemsPerPage !== undefined) qs.set('itemsPerPage', String(params.itemsPerPage));
    if (params.searchTerm) qs.set('searchTerm', params.searchTerm);
    if (params.orderBy) qs.set('orderBy', params.orderBy);
    const query = qs.toString();
    return this.request<{ tags: Paginated<TagInfo> }>(
      `/rest/v3/tags/stats${query ? `?${query}` : ''}`,
    );
  }

  async renameTag(oldName: string, newName: string): Promise<void> {
    return this.request<void>('/rest/v3/tags', {
      method: 'PUT',
      body: JSON.stringify({ oldName, newName }),
    });
  }

  async deleteTags(tags: string[]): Promise<void> {
    const qs = new URLSearchParams();
    for (const tag of tags) {
      qs.append('tags[]', tag);
    }
    return this.request<void>(`/rest/v3/tags?${qs.toString()}`, {
      method: 'DELETE',
    });
  }

  async getTagVisits(tag: string, params: VisitsQueryParams = {}): Promise<{ visits: Paginated<Visit> }> {
    const qs = new URLSearchParams();
    appendVisitsQuery(qs, params);
    const query = qs.toString();
    return this.request<{ visits: Paginated<Visit> }>(
      `/rest/v3/tags/${encodeURIComponent(tag)}/visits${query ? `?${query}` : ''}`,
    );
  }

  async listDomains(): Promise<DomainsResponse> {
    return this.request<DomainsResponse>('/rest/v3/domains');
  }

  async setDomainRedirects(payload: SetDomainRedirectsPayload): Promise<NotFoundRedirects> {
    return this.request<NotFoundRedirects>('/rest/v3/domains/redirects', {
      method: 'PATCH',
      body: JSON.stringify(payload),
    });
  }

  async getDomainVisits(
    domain: string,
    params: VisitsQueryParams = {},
  ): Promise<{ visits: Paginated<Visit> }> {
    const qs = new URLSearchParams();
    appendVisitsQuery(qs, params);
    const query = qs.toString();
    return this.request<{ visits: Paginated<Visit> }>(
      `/rest/v3/domains/${encodeURIComponent(domain)}/visits${query ? `?${query}` : ''}`,
    );
  }

  async getOrphanVisits(params: VisitsQueryParams = {}): Promise<{ visits: Paginated<OrphanVisit> }> {
    const qs = new URLSearchParams();
    appendVisitsQuery(qs, params);
    const query = qs.toString();
    return this.request<{ visits: Paginated<OrphanVisit> }>(
      `/rest/v3/visits/orphan${query ? `?${query}` : ''}`,
    );
  }

  async deleteOrphanVisits(): Promise<{ deletedVisits: number }> {
    return this.request<{ deletedVisits: number }>('/rest/v3/visits/orphan', {
      method: 'DELETE',
    });
  }

  async getNonOrphanVisits(params: VisitsQueryParams = {}): Promise<{ visits: Paginated<Visit> }> {
    const qs = new URLSearchParams();
    appendVisitsQuery(qs, params);
    const query = qs.toString();
    return this.request<{ visits: Paginated<Visit> }>(
      `/rest/v3/visits/non-orphan${query ? `?${query}` : ''}`,
    );
  }

  async getMercureInfo(): Promise<MercureInfoResponse> {
    return this.request<MercureInfoResponse>('/rest/v3/mercure-info');
  }

  /**
   * Non-mutating probe of tag write permissions:
   * Sending empty oldName/newName returns 403 forbidden-tag-operation for restricted keys
   * (AUTHORED_SHORT_URLS / DOMAIN_SPECIFIC) or 400 invalid-data for Admin keys.
   */
  async probeTagWritePermission(): Promise<boolean> {
    try {
      await this.renameTag('', '');
      return true;
    } catch (err) {
      if (err instanceof ShlinkApiError) {
        if (err.status === 403) return false;
        if (err.status === 400) return true;
      }
      throw err;
    }
  }
}
