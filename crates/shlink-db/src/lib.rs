//! Multi-database abstraction layer supporting SQLite, PostgreSQL, MySQL, MariaDB, and MSSQL.

pub mod dialect;
pub mod error;
pub mod migrations;
pub mod pool;
pub mod repo;

pub use error::{DbError, DbResult};
pub use pool::DatabasePool;
pub use repo::{
    ApiKeyRepo, DomainRepo, GeolocationUpdateRepo, RecordVisitInput, RedirectRuleRepo,
    RepositoryRegistry, ShortUrlRepo, TagRepo, UnlocatedVisit, VisitRepo, VisitWithContext,
};
