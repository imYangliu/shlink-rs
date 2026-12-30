pub mod api_key;
pub mod common;
pub mod domain;
pub mod geolocation;
pub mod redirect_rule;
pub mod short_url;
pub mod tag;
pub mod visit;

pub use api_key::ApiKeyRepo;
pub use domain::DomainRepo;
pub use geolocation::GeolocationUpdateRepo;
pub use redirect_rule::RedirectRuleRepo;
pub use short_url::ShortUrlRepo;
pub use tag::TagRepo;
pub use visit::{RecordVisitInput, UnlocatedVisit, VisitRepo, VisitWithContext};

use crate::pool::DatabasePool;

/// Convenience handle providing access to all Shlink repositories backed by a `DatabasePool`.
#[derive(Clone)]
pub struct RepositoryRegistry {
    pub api_keys: ApiKeyRepo,
    pub domains: DomainRepo,
    pub short_urls: ShortUrlRepo,
    pub redirect_rules: RedirectRuleRepo,
    pub tags: TagRepo,
    pub visits: VisitRepo,
    pub geolocation_updates: GeolocationUpdateRepo,
}

impl RepositoryRegistry {
    #[must_use]
    pub fn new(pool: DatabasePool) -> Self {
        Self {
            api_keys: ApiKeyRepo::new(pool.clone()),
            domains: DomainRepo::new(pool.clone()),
            short_urls: ShortUrlRepo::new(pool.clone()),
            redirect_rules: RedirectRuleRepo::new(pool.clone()),
            tags: TagRepo::new(pool.clone()),
            visits: VisitRepo::new(pool.clone()),
            geolocation_updates: GeolocationUpdateRepo::new(pool),
        }
    }
}

impl DatabasePool {
    #[must_use]
    pub fn repos(&self) -> RepositoryRegistry {
        RepositoryRegistry::new(self.clone())
    }

    #[must_use]
    pub fn api_keys(&self) -> ApiKeyRepo {
        ApiKeyRepo::new(self.clone())
    }

    #[must_use]
    pub fn domains(&self) -> DomainRepo {
        DomainRepo::new(self.clone())
    }

    #[must_use]
    pub fn short_urls(&self) -> ShortUrlRepo {
        ShortUrlRepo::new(self.clone())
    }

    #[must_use]
    pub fn redirect_rules(&self) -> RedirectRuleRepo {
        RedirectRuleRepo::new(self.clone())
    }

    #[must_use]
    pub fn tags(&self) -> TagRepo {
        TagRepo::new(self.clone())
    }

    #[must_use]
    pub fn visits(&self) -> VisitRepo {
        VisitRepo::new(self.clone())
    }

    #[must_use]
    pub fn geolocation_updates(&self) -> GeolocationUpdateRepo {
        GeolocationUpdateRepo::new(self.clone())
    }
}
