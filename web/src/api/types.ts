export interface HealthLinks {
  about: string;
  project: string;
}

export interface HealthResponse {
  status: 'pass' | 'fail' | string;
  version: string;
  links?: HealthLinks;
}

export interface ProblemDetails {
  type?: string;
  title?: string;
  detail?: string;
  status?: number;
  invalidElements?: string[];
  customSlug?: string;
  domain?: string;
  shortCode?: string;
  threshold?: number;
  oldName?: string;
  newName?: string;
  tag?: string;
}

export interface VisitsSummary {
  total: number;
  nonBots: number;
  bots: number;
}

export interface ShortUrlMeta {
  validSince: string | null;
  validUntil: string | null;
  maxVisits: number | null;
}

export interface ShortUrl {
  shortCode: string;
  shortUrl: string;
  longUrl: string;
  dateCreated: string;
  visitsSummary: VisitsSummary;
  tags: string[];
  meta: ShortUrlMeta;
  domain: string | null;
  title: string | null;
  crawlable: boolean;
  forwardQuery: boolean;
  hasRedirectRules: boolean;
}

export interface Pagination {
  currentPage: number;
  pagesCount: number;
  itemsPerPage: number;
  itemsInCurrentPage: number;
  totalItems: number;
}

export interface Paginated<T> {
  data: T[];
  pagination: Pagination;
}

export type ShortUrlOrderField =
  | 'dateCreated-DESC'
  | 'dateCreated-ASC'
  | 'shortCode-ASC'
  | 'shortCode-DESC'
  | 'longUrl-ASC'
  | 'longUrl-DESC'
  | 'title-ASC'
  | 'title-DESC'
  | 'visits-DESC'
  | 'visits-ASC'
  | 'nonBotVisits-DESC'
  | 'nonBotVisits-ASC';

export interface ShortUrlsListParams {
  page?: number;
  itemsPerPage?: number;
  searchTerm?: string;
  tags?: string[];
  tagsMode?: 'any' | 'all';
  excludeTags?: string[];
  excludeTagsMode?: 'any' | 'all';
  orderBy?: ShortUrlOrderField;
  startDate?: string;
  endDate?: string;
  excludeMaxVisitsReached?: boolean;
  excludePastValidUntil?: boolean;
  domain?: string;
  apiKeyName?: string;
}

export interface ShortUrlCreation {
  longUrl: string;
  validSince?: string | null;
  validUntil?: string | null;
  maxVisits?: number | null;
  tags?: string[];
  title?: string | null;
  crawlable?: boolean;
  forwardQuery?: boolean;
  customSlug?: string;
  pathPrefix?: string;
  findIfExists?: boolean;
  domain?: string;
  shortCodeLength?: number;
}

export interface ShortUrlEdition {
  longUrl?: string;
  validSince?: string | null;
  validUntil?: string | null;
  maxVisits?: number | null;
  tags?: string[];
  title?: string | null;
  crawlable?: boolean;
  forwardQuery?: boolean;
}

export type RedirectConditionType =
  | 'device'
  | 'language'
  | 'query-param'
  | 'any-value-query-param'
  | 'valueless-query-param'
  | 'ip-address'
  | 'geolocation-country-code'
  | 'geolocation-city-name'
  | 'before-date'
  | 'after-date'
  | 'browser';

export interface RedirectCondition {
  type: RedirectConditionType;
  matchKey: string | null;
  matchValue: string | null;
}

export interface ShortUrlRedirectRule {
  longUrl: string;
  priority: number;
  conditions: RedirectCondition[];
}

export interface SetShortUrlRedirectRule {
  longUrl: string;
  conditions: RedirectCondition[];
}

export interface RedirectRulesResponse {
  defaultLongUrl: string;
  redirectRules: ShortUrlRedirectRule[];
}

export type TagsOrderField =
  | 'tag-ASC'
  | 'tag-DESC'
  | 'shortUrlsCount-DESC'
  | 'shortUrlsCount-ASC'
  | 'visits-DESC'
  | 'visits-ASC'
  | 'nonBotVisits-DESC'
  | 'nonBotVisits-ASC';

export interface TagInfo {
  tag: string;
  shortUrlsCount: number;
  visitsSummary: VisitsSummary;
}

export interface TagsListParams {
  page?: number;
  itemsPerPage?: number;
  searchTerm?: string;
  orderBy?: TagsOrderField;
}

export interface NotFoundRedirects {
  baseUrlRedirect: string | null;
  regular404Redirect: string | null;
  invalidShortUrlRedirect: string | null;
}

export interface DomainItem {
  domain: string;
  isDefault: boolean;
  redirects: NotFoundRedirects;
}

export interface DomainsResponse {
  domains: {
    data: DomainItem[];
    defaultRedirects?: NotFoundRedirects;
  };
}

export interface SetDomainRedirectsPayload {
  domain: string;
  baseUrlRedirect?: string | null;
  regular404Redirect?: string | null;
  invalidShortUrlRedirect?: string | null;
}

export interface GlobalVisitsResponse {
  visits: {
    nonOrphanVisits: VisitsSummary;
    orphanVisits: VisitsSummary;
  };
}

export interface VisitLocation {
  cityName: string | null;
  countryCode: string | null;
  countryName: string | null;
  latitude: number;
  longitude: number;
  regionName: string | null;
  timezone: string | null;
}

export interface Visit {
  referer: string | null;
  date: string;
  userAgent: string | null;
  visitLocation: VisitLocation | null;
  potentialBot: boolean;
  visitedUrl: string | null;
  redirectUrl?: string | null;
}

export type OrphanVisitType = 'invalid_short_url' | 'base_url' | 'regular_404';

export interface OrphanVisit extends Visit {
  type: OrphanVisitType;
}

export interface VisitsQueryParams {
  startDate?: string;
  endDate?: string;
  page?: number;
  itemsPerPage?: number;
  excludeBots?: boolean;
  domain?: string;
  type?: OrphanVisitType;
}

export interface MercureInfoResponse {
  mercureHubUrl: string;
  token?: string;
  jwt?: string;
  jwtExpiration: string;
  version: string;
}

export interface QrCodeOptions {
  size?: number;
  margin?: number;
  format?: 'png' | 'svg' | 'webp';
  errorCorrection?: 'L' | 'M' | 'Q' | 'H';
  roundBlockSize?: boolean;
  color?: string;
  bgColor?: string;
}

export interface ConnectionProfile {
  id: string;
  label: string;
  apiKey: string;
  serverUrl: string; // "" means same-origin
  lastValidatedAt?: string;
}

export interface KeyScopeReport {
  authenticated: boolean;
  health: HealthResponse | null;
  domainsCount: number;
  accessibleDomains: string[];
  hasDefaultDomainAccess: boolean;
  orphanVisitsVisible: boolean;
  orphanVisitsTotal: number;
  nonOrphanVisitsTotal: number;
  tagWriteAllowed: boolean | null; // null if not yet probed
  inferredRoleSummary: string;
}
