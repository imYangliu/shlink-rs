use clap::{Parser, Subcommand, ValueEnum};
use shlink_core::{ImportSource, OrphanVisitType};

#[derive(Debug, Clone, Parser)]
#[command(
    name = "shlink-rs",
    version,
    about = "Shlink-RS: Rust reimplementation of Shlink with embedded Web UI"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Commands>,
}

impl Cli {
    /// Symfony accepts multi-letter shortcuts. Expand only exact options for this subcommand.
    pub fn try_parse_compatible(
        args: impl IntoIterator<Item = std::ffi::OsString>,
    ) -> Result<Self, clap::Error> {
        let mut args: Vec<_> = args.into_iter().collect();
        if args.get(1).is_some_and(|s| s == "short-url:list") {
            for arg in &mut args[2..] {
                *arg = match arg.to_str() {
                    Some("--") => break,
                    Some("-kn") => "--api-key-name".into(),
                    Some("-st") => "--search-term".into(),
                    Some("-et") => "--exclude-tag".into(),
                    _ => continue,
                };
            }
        }
        Self::try_parse_from(args)
    }

    /// Returns `true` when the CLI invocation should start the HTTP server (`serve` or no subcommand).
    #[must_use]
    pub fn is_serve(&self) -> bool {
        matches!(self.command, None | Some(Commands::Serve))
    }

    /// Consume the parsed CLI into the selected subcommand (defaulting to `Commands::Serve`).
    #[must_use]
    pub fn into_command(self) -> Commands {
        self.command.unwrap_or(Commands::Serve)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum VisitsFormat {
    #[default]
    Full,
    Paginated,
    Csv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ImportSourceArg {
    Csv,
    Shlink,
    Bitly,
    Yourls,
}

impl From<ImportSourceArg> for ImportSource {
    fn from(value: ImportSourceArg) -> Self {
        match value {
            ImportSourceArg::Csv => Self::Csv,
            ImportSourceArg::Shlink => Self::Shlink,
            ImportSourceArg::Bitly => Self::Bitly,
            ImportSourceArg::Yourls => Self::Yourls,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OrphanVisitTypeArg {
    #[value(name = "invalid_short_url", alias = "invalid-short-url")]
    InvalidShortUrl,
    #[value(name = "base_url", alias = "base-url")]
    BaseUrl,
    #[value(name = "regular_404", alias = "regular-404")]
    Regular404,
}

impl From<OrphanVisitTypeArg> for OrphanVisitType {
    fn from(value: OrphanVisitTypeArg) -> Self {
        match value {
            OrphanVisitTypeArg::InvalidShortUrl => Self::InvalidShortUrl,
            OrphanVisitTypeArg::BaseUrl => Self::BaseUrl,
            OrphanVisitTypeArg::Regular404 => Self::Regular404,
        }
    }
}

#[derive(Debug, Clone, Subcommand)]
pub enum Commands {
    /// Start the HTTP server (REST API, short URL redirects, and embedded Web UI)
    Serve,

    /// Verify database connectivity and print active driver info
    #[command(name = "db:ping")]
    DbPing,

    /// Create the configured database if it does not already exist
    #[command(name = "db:create")]
    DbCreate,

    /// Run pending database schema migrations and seed `INITIAL_API_KEY` if configured
    #[command(name = "db:migrate")]
    DbMigrate,

    /// Generate a new valid API key
    #[command(name = "api-key:generate")]
    ApiKeyGenerate {
        /// The unique name by which this API key will be known
        #[arg(short = 'm', long = "name")]
        name: Option<String>,
        /// The date in which the API key should expire (ISO-8601)
        #[arg(short = 'e', long = "expiration-date")]
        expiration_date: Option<String>,
        /// Adds the `AUTHORED_SHORT_URLS` role to the new API key
        #[arg(short = 'a', long = "author-only")]
        author_only: bool,
        /// Adds the `DOMAIN_SPECIFIC` role to the new API key, with provided domain
        #[arg(short = 'd', long = "domain-only")]
        domain_only: Option<String>,
        /// Adds the `NO_ORPHAN_VISITS` role to the new API key
        #[arg(short = 'o', long = "no-orphan-visits")]
        no_orphan_visits: bool,
        /// Explicit plaintext API key value to register instead of generating a random UUID
        #[arg(short = 'k', long = "key", conflicts_with = "key_hash")]
        key: Option<String>,
        /// Pre-computed 64-char SHA-256 hex digest of an existing API key to import directly
        #[arg(long = "key-hash", conflicts_with = "key")]
        key_hash: Option<String>,
    },

    /// Tries to create initial API key if no keys exist yet
    #[command(name = "api-key:initial")]
    ApiKeyInitial {
        /// The initial API key to create
        api_key: Option<String>,
    },

    /// Lists all the available API keys
    #[command(name = "api-key:list")]
    ApiKeyList {
        /// Tells if only enabled API keys should be returned
        #[arg(short = 'e', long = "enabled-only")]
        enabled_only: bool,
    },

    /// Disables an API key by name
    #[command(name = "api-key:disable")]
    ApiKeyDisable {
        /// The name of the API key to disable
        name: Option<String>,
    },

    /// Renames an API key by name
    #[command(name = "api-key:rename")]
    ApiKeyRename {
        /// Current name of the API key to rename
        old_name: Option<String>,
        /// New name to set to the API key
        new_name: Option<String>,
    },

    /// Deletes an API key by name
    #[command(name = "api-key:delete")]
    ApiKeyDelete {
        /// The API key name to delete
        name: Option<String>,
        /// Delete without interactive confirmation
        #[arg(short = 'f', long = "force")]
        force: bool,
    },

    /// Generates a short URL for provided long URL and returns it
    #[command(name = "short-url:create")]
    ShortUrlCreate {
        /// The long URL to shorten
        long_url: Option<String>,
        /// Tags to apply to the short URL
        #[arg(short = 't', long = "tag")]
        tags: Vec<String>,
        /// The date from which this short URL will be valid (ISO-8601)
        #[arg(short = 's', long = "valid-since")]
        valid_since: Option<String>,
        /// The date until which this short URL will be valid (ISO-8601)
        #[arg(short = 'u', long = "valid-until")]
        valid_until: Option<String>,
        /// Maximum number of visits for this short URL
        #[arg(short = 'm', long = "max-visits", value_parser = clap::value_parser!(u64).range(..=2_147_483_647))]
        max_visits: Option<u64>,
        /// A descriptive title for the short URL
        #[arg(long = "title")]
        title: Option<String>,
        /// Tells if this short URL will be included as "Allow" in robots.txt
        #[arg(short = 'r', long = "crawlable")]
        crawlable: bool,
        /// Disables forwarding of query string parameters to the long URL
        #[arg(short = 'w', long = "no-forward-query")]
        no_forward_query: bool,
        /// The domain to which this short URL will be attached
        #[arg(short = 'd', long = "domain")]
        domain: Option<String>,
        /// Custom slug to use instead of generating a random short code
        #[arg(short = 'c', long = "custom-slug")]
        custom_slug: Option<String>,
        /// Length for generated short code (ignored if --custom-slug is provided)
        #[arg(short = 'l', long = "short-code-length")]
        short_code_length: Option<usize>,
        /// Prefix to prepend before the generated short code or custom slug
        #[arg(short = 'p', long = "path-prefix")]
        path_prefix: Option<String>,
        /// Return an existing matching short URL if found instead of creating a new one
        #[arg(short = 'f', long = "find-if-exists")]
        find_if_exists: bool,
    },

    /// Edit an existing short URL
    #[command(name = "short-url:edit")]
    ShortUrlEdit {
        /// The short code to edit
        short_code: Option<String>,
        /// The domain to which the short URL is attached
        #[arg(short = 'd', long = "domain")]
        domain: Option<String>,
        /// The new long URL to set
        #[arg(short = 'l', long = "long-url")]
        long_url: Option<String>,
        /// Tags to apply to the short URL (replaces existing tags)
        #[arg(short = 't', long = "tag")]
        tags: Option<Vec<String>>,
        /// Clear all tags from the short URL
        #[arg(long = "clear-tags")]
        clear_tags: bool,
        /// The date from which this short URL will be valid (ISO-8601)
        #[arg(short = 's', long = "valid-since")]
        valid_since: Option<String>,
        /// Clear the validSince date
        #[arg(long = "clear-valid-since")]
        clear_valid_since: bool,
        /// The date until which this short URL will be valid (ISO-8601)
        #[arg(short = 'u', long = "valid-until")]
        valid_until: Option<String>,
        /// Clear the validUntil date
        #[arg(long = "clear-valid-until")]
        clear_valid_until: bool,
        /// Limit the number of visits for this short URL
        #[arg(short = 'm', long = "max-visits", value_parser = clap::value_parser!(u64).range(..=2_147_483_647))]
        max_visits: Option<u64>,
        /// Clear the maxVisits limit
        #[arg(long = "clear-max-visits")]
        clear_max_visits: bool,
        /// A descriptive title for the short URL
        #[arg(long = "title")]
        title: Option<String>,
        /// Clear the title
        #[arg(long = "clear-title")]
        clear_title: bool,
        /// Include this short URL in robots.txt
        #[arg(short = 'r', long = "crawlable")]
        crawlable: bool,
        /// Exclude this short URL from robots.txt
        #[arg(long = "no-crawlable")]
        no_crawlable: bool,
        /// Disables forwarding of query string parameters to the long URL
        #[arg(short = 'w', long = "no-forward-query")]
        no_forward_query: bool,
        /// Enables forwarding of query string parameters to the long URL
        #[arg(long = "forward-query")]
        forward_query: bool,
    },

    /// Returns the long URL behind a short code
    #[command(name = "short-url:resolve")]
    ShortUrlResolve {
        /// The short code to resolve
        short_code: Option<String>,
        /// The domain to which the short URL is attached
        #[arg(short = 'd', long = "domain")]
        domain: Option<String>,
    },

    /// List all short URLs (-st search term, -et excluded tag, -kn API key name)
    #[command(name = "short-url:list")]
    ShortUrlList {
        /// The first page to list (10 items per page unless --all is provided)
        #[arg(short = 'p', long = "page", default_value_t = 1)]
        page: u64,
        /// Disables pagination and lists all matching short URLs
        #[arg(long = "all")]
        all: bool,
        /// Only return short URLs created on or after this date (ISO-8601)
        #[arg(short = 's', long = "start-date")]
        start_date: Option<String>,
        /// Only return short URLs created on or before this date (ISO-8601)
        #[arg(short = 'e', long = "end-date")]
        end_date: Option<String>,
        /// Search term filtering across longUrl, shortCode, title, domain, and tags
        #[arg(long = "search-term")]
        search_term: Option<String>,
        /// Filter results by domain (use DEFAULT for default domain)
        #[arg(short = 'd', long = "domain")]
        domain: Option<String>,
        /// List of tags that short URLs need to include
        #[arg(short = 't', long = "tag")]
        tags: Vec<String>,
        /// Require short URLs to include ALL provided tags
        #[arg(long = "tags-all")]
        tags_all: bool,
        /// List of tags that short URLs should NOT include
        #[arg(long = "exclude-tag")]
        exclude_tags: Vec<String>,
        /// Exclude short URLs only if they include ALL provided excluded tags
        #[arg(long = "exclude-tags-all")]
        exclude_tags_all: bool,
        /// Exclude short URLs that reached their max visits limit
        #[arg(long = "exclude-max-visits-reached")]
        exclude_max_visits_reached: bool,
        /// Exclude short URLs whose validUntil date is in the past
        #[arg(long = "exclude-past-valid-until")]
        exclude_past_valid_until: bool,
        /// Order results by field (e.g. dateCreated-DESC, visits-DESC)
        #[arg(short = 'o', long = "order-by")]
        order_by: Option<String>,
        /// Filter short URLs created by the API key matching provided name
        #[arg(long = "api-key-name")]
        api_key_name: Option<String>,
        /// Display tags column
        #[arg(long = "show-tags")]
        show_tags: bool,
        /// Display domain column
        #[arg(long = "show-domain")]
        show_domain: bool,
        /// Display API key name column
        #[arg(short = 'k', long = "show-api-key")]
        show_api_key: bool,
    },

    /// Deletes a short URL
    #[command(name = "short-url:delete")]
    ShortUrlDelete {
        /// The short code for the short URL to be deleted
        short_code: Option<String>,
        /// The domain if the short code does not belong to the default one
        #[arg(short = 'd', long = "domain")]
        domain: Option<String>,
        /// Ignores the safety visits threshold check
        #[arg(short = 'i', long = "ignore-threshold")]
        ignore_threshold: bool,
    },

    /// Deletes all short URLs that are considered expired
    #[command(name = "short-url:delete-expired")]
    ShortUrlDeleteExpired {
        /// Also delete short URLs which reached their max amount of visits
        #[arg(long = "evaluate-max-visits")]
        evaluate_max_visits: bool,
        /// Delete short URLs without interactive confirmation
        #[arg(short = 'f', long = "force")]
        force: bool,
        /// Only check how many short URLs would be deleted without deleting them
        #[arg(long = "dry-run")]
        dry_run: bool,
    },

    /// Returns the detailed visits information for provided short code
    #[command(name = "short-url:visits")]
    ShortUrlVisits {
        /// The short code whose visits to display
        short_code: Option<String>,
        /// The domain for the short code
        #[arg(short = 'd', long = "domain")]
        domain: Option<String>,
        /// Only return visits on or after this date
        #[arg(short = 's', long = "start-date")]
        start_date: Option<String>,
        /// Only return visits on or before this date
        #[arg(short = 'e', long = "end-date")]
        end_date: Option<String>,
        /// Output format (full, paginated, or csv)
        #[arg(short = 'f', long = "format", value_enum, default_value_t = VisitsFormat::Full)]
        format: VisitsFormat,
    },

    /// Deletes visits from a short URL
    #[command(name = "short-url:visits-delete")]
    ShortUrlVisitsDelete {
        /// The short code whose visits will be deleted
        short_code: Option<String>,
        /// The domain if the short code does not belong to the default one
        #[arg(short = 'd', long = "domain")]
        domain: Option<String>,
        /// Delete without interactive confirmation
        #[arg(short = 'f', long = "force")]
        force: bool,
    },

    /// Lists or sets conditional redirect rules for a short URL
    #[command(name = "short-url:manage-rules")]
    ShortUrlManageRules {
        /// The short code whose redirect rules to manage
        short_code: Option<String>,
        /// The domain of the short code
        #[arg(short = 'd', long = "domain")]
        domain: Option<String>,
        /// JSON array of redirect rules to set non-interactively
        #[arg(long = "rules")]
        rules: Option<String>,
        /// Clear all redirect rules for this short URL
        #[arg(long = "clear")]
        clear: bool,
    },

    /// Imports short URLs, tags, redirect rules, and visits from external sources
    #[command(name = "short-url:import")]
    ShortUrlImport {
        /// Import source format
        #[arg(value_enum)]
        source: ImportSourceArg,
        /// Path to import file
        #[arg(long = "file")]
        file: Option<String>,
        /// Remote URL to fetch import payload from
        #[arg(long = "url")]
        url: Option<String>,
        /// Bearer token when fetching from --url
        #[arg(long = "token")]
        token: Option<String>,
        /// Shlink REST API key (`X-Api-Key`) when migrating directly from a live Shlink server via --url
        #[arg(short = 'k', long = "api-key")]
        api_key: Option<String>,
        /// Preserve original short codes from the import source when available
        #[arg(long = "import-short-codes")]
        import_short_codes: bool,
        /// Import short URL visits
        #[arg(long = "import-visits")]
        import_visits: bool,
        /// Import orphan visits (for Shlink JSON imports)
        #[arg(long = "import-orphan-visits")]
        import_orphan_visits: bool,
    },

    /// Lists existing tags with URL and visit counts
    #[command(name = "tag:list")]
    TagList,

    /// Renames one existing tag
    #[command(name = "tag:rename")]
    TagRename {
        /// Current name of the tag
        old_name: Option<String>,
        /// New name of the tag
        new_name: Option<String>,
    },

    /// Deletes one or more tags
    #[command(name = "tag:delete")]
    TagDelete {
        /// The name(s) of the tags to delete
        #[arg(short = 't', long = "name")]
        names: Vec<String>,
    },

    /// Returns the list of visits for provided tag
    #[command(name = "tag:visits")]
    TagVisits {
        /// The tag whose visits to list
        tag: Option<String>,
        /// Return visits belonging to this domain only (use DEFAULT for default domain)
        #[arg(short = 'd', long = "domain")]
        domain: Option<String>,
        /// Only return visits on or after this date
        #[arg(short = 's', long = "start-date")]
        start_date: Option<String>,
        /// Only return visits on or before this date
        #[arg(short = 'e', long = "end-date")]
        end_date: Option<String>,
        /// Output format (full, paginated, or csv)
        #[arg(short = 'f', long = "format", value_enum, default_value_t = VisitsFormat::Full)]
        format: VisitsFormat,
    },

    /// List all domains that have been used for short URLs or redirects
    #[command(name = "domain:list")]
    DomainList {
        /// Display an extra column with the "not found" redirects for every domain
        #[arg(short = 'r', long = "show-redirects")]
        show_redirects: bool,
    },

    /// Set specific "not found" redirects for individual domains
    #[command(name = "domain:redirects")]
    DomainRedirects {
        /// The domain authority to configure
        domain: Option<String>,
        /// URL to redirect to when hitting this domain's base URL
        #[arg(long = "base-url-redirect")]
        base_url_redirect: Option<String>,
        /// URL to redirect to when hitting a regular 404 URL
        #[arg(long = "regular-404-redirect")]
        regular_404_redirect: Option<String>,
        /// URL to redirect to when hitting an invalid short URL
        #[arg(long = "invalid-short-url-redirect")]
        invalid_short_url_redirect: Option<String>,
        /// Clear the baseUrlRedirect setting
        #[arg(long = "clear-base-url-redirect")]
        clear_base_url_redirect: bool,
        /// Clear the regular404Redirect setting
        #[arg(long = "clear-regular-404-redirect")]
        clear_regular_404_redirect: bool,
        /// Clear the invalidShortUrlRedirect setting
        #[arg(long = "clear-invalid-short-url-redirect")]
        clear_invalid_short_url_redirect: bool,
    },

    /// Returns the list of visits for provided domain
    #[command(name = "domain:visits")]
    DomainVisits {
        /// The domain whose visits to list (use DEFAULT for default domain)
        domain: Option<String>,
        /// Only return visits on or after this date
        #[arg(short = 's', long = "start-date")]
        start_date: Option<String>,
        /// Only return visits on or before this date
        #[arg(short = 'e', long = "end-date")]
        end_date: Option<String>,
        /// Output format (full, paginated, or csv)
        #[arg(short = 'f', long = "format", value_enum, default_value_t = VisitsFormat::Full)]
        format: VisitsFormat,
    },

    /// Returns the list of orphan visits
    #[command(name = "visit:orphan")]
    VisitOrphan {
        /// Return visits belonging to this domain only (use DEFAULT for default domain)
        #[arg(short = 'd', long = "domain")]
        domain: Option<String>,
        /// Return visits only with this orphan type
        #[arg(short = 't', long = "type", value_enum)]
        visit_type: Option<OrphanVisitTypeArg>,
        /// Only return visits on or after this date
        #[arg(short = 's', long = "start-date")]
        start_date: Option<String>,
        /// Only return visits on or before this date
        #[arg(short = 'e', long = "end-date")]
        end_date: Option<String>,
        /// Output format (full, paginated, or csv)
        #[arg(short = 'f', long = "format", value_enum, default_value_t = VisitsFormat::Full)]
        format: VisitsFormat,
    },

    /// Returns the list of non-orphan visits
    #[command(name = "visit:non-orphan")]
    VisitNonOrphan {
        /// Return visits belonging to this domain only (use DEFAULT for default domain)
        #[arg(short = 'd', long = "domain")]
        domain: Option<String>,
        /// Only return visits on or after this date
        #[arg(short = 's', long = "start-date")]
        start_date: Option<String>,
        /// Only return visits on or before this date
        #[arg(short = 'e', long = "end-date")]
        end_date: Option<String>,
        /// Output format (full, paginated, or csv)
        #[arg(short = 'f', long = "format", value_enum, default_value_t = VisitsFormat::Full)]
        format: VisitsFormat,
    },

    /// Deletes all orphan visits
    #[command(name = "visit:orphan-delete")]
    VisitOrphanDelete {
        /// Delete without interactive confirmation
        #[arg(short = 'f', long = "force")]
        force: bool,
    },

    /// Downloads/updates the GeoLite2-City .mmdb database file
    #[command(name = "visit:download-db")]
    VisitDownloadDb,

    /// Geolocates unlocated visits using the `GeoLite2` database
    #[command(name = "visit:locate")]
    VisitLocate {
        /// Retry visits that were previously located with an empty location
        #[arg(short = 'r', long = "retry")]
        retry: bool,
        /// When provided with --retry, locate all existing visits regardless of existing location
        #[arg(short = 'a', long = "all")]
        all: bool,
        /// Skip interactive confirmation when running with --retry --all
        #[arg(short = 'f', long = "force")]
        force: bool,
    },

    /// Send existing visits to the configured Matomo instance
    #[command(name = "integration:matomo:send-visits")]
    IntegrationMatomoSendVisits {
        /// Only visits created on or after this date will be sent to Matomo
        #[arg(short = 's', long = "since")]
        since: Option<String>,
        /// Only visits created on or before this date will be sent to Matomo
        #[arg(short = 'u', long = "until")]
        until: Option<String>,
        /// Skip interactive confirmation
        #[arg(short = 'f', long = "force")]
        force: bool,
    },

    /// Display current resolved value for a Shlink environment variable
    #[command(name = "env-var:read")]
    EnvVarRead {
        /// The environment variable name to read
        env_var: Option<String>,
    },
}
