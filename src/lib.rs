#![forbid(unsafe_code)]
#[cfg(feature = "decoder-checks")]
#[doc(hidden)]
pub mod verification {
    #[cfg(feature = "network")]
    pub use crate::net::check_protocol;
    #[cfg(feature = "network")]
    pub use crate::net::session_checks::check_session;
    pub use crate::pages::check_page;
    pub use crate::sql::check_sql;
    pub use crate::storage::check_segment;
    pub use crate::storage::check_wal;
}
mod budget;
#[cfg(test)]
mod decoder_cases;
pub use budget::{MemoryGroup, RowLayout, StorageLimits, StorageProfile};
mod commit;
pub use commit::CommitOptions;
mod ddl;
mod engine;
mod events;
mod rekey;
mod rules;
mod webhooks;
pub use webhooks::Registry as WebhookRegistry;
mod history;
mod login;
mod maintenance;
mod model;
mod pages;
mod pipeline;
mod rank;
pub use pipeline::WritePipeline;
mod pool;
mod procedure;
mod views;
pub use pool::PageOptions;
mod relations;
mod security;
mod snapshots;
mod statistics;
mod storage;
pub use storage::ReclaimOptions;
mod streams;
#[cfg(feature = "network")]
pub use webhooks::{dispatch as dispatch_webhooks, dispatch_fixture, verify_signature};
mod query;
mod record;
mod sql;
pub use engine::{AutomaticMaintenance, Database, OpenProgress, Session, Statement};
pub mod demo;
#[cfg(feature = "network")]
pub mod http;
#[cfg(feature = "network")]
pub mod net;
#[cfg(feature = "network")]
mod orbit;
pub type Result<T> = std::result::Result<T, Error>;
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("atomic condition not met")]
    GuardFailed {
        step: Option<usize>,
        missing: Option<bool>,
    },
    #[error("index matches multiple visible rows")]
    AmbiguousKey,
    #[error("login capacity busy, retry later")]
    LoginBusy,
    #[error("duplicate key")]
    DuplicateKey,
    #[error("row violates check constraint")]
    CheckViolation,
    #[error("foreign key constraint")]
    ForeignKey,
    #[error("required field missing or null")]
    NotNull,
    #[error("database exists")]
    DatabaseExists,
    #[error("database not found")]
    DatabaseNotFound,
    #[error("no database selected")]
    NoDatabaseSelected,
    #[error("table exists")]
    TableExists,
    #[error("table not found")]
    TableNotFound,
    #[error("column exists")]
    ColumnExists,
    #[error("column not found")]
    ColumnNotFound,
    #[error("index exists")]
    IndexExists,
    #[error("index not found")]
    IndexNotFound,
    #[error("schema mismatch")]
    SchemaMismatch,
    #[error("dependency exists")]
    DependencyExists,
    #[error("migration mismatch")]
    MigrationMismatch,
    #[error("database is shutting down")]
    ShuttingDown,
    #[error("statement cancelled before commit, start a new transaction")]
    Cancelled,
    #[error("webhook queue limit reached, drain pending work or review retention and limits")]
    OutboxFull,
    #[error("audit export queue full, restore the archive and drain pending records")]
    AuditFull,
    #[error("shared disk maintenance busy, retry later")]
    MaintenanceBusy,
    #[error("temporary disk quota exceeded")]
    TempLimit,
    #[error("metadata quota exceeded")]
    MetadataLimit,
    #[error("shared query memory quota exceeded")]
    QueryLimit,
    #[error("shared transient memory quota exceeded")]
    TransientLimit,
    #[error("shared decoded object quota exceeded")]
    DecodedLimit,
    #[error("{0}")]
    Invalid(String),
    #[error("denied")]
    Denied,
    #[error("conflict, retry transaction")]
    Conflict,
    #[error("change cursor expired, resynchronize before resetting")]
    CursorExpired,
    #[error(
        "operation_seq missing or expired, reconcile the outcome before submitting a new operation"
    )]
    ReceiptExpired,
    #[error("outcome unknown, reopen before retry")]
    Unknown,
    #[error("storage or transport failure: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid encoding: {0}")]
    Json(#[from] serde_json::Error),
}
impl Error {
    /// Stable error class shared by native replies and per-write pipeline results.
    pub fn code(&self) -> &'static str {
        match self {
            Self::GuardFailed { .. } => "GUARD_FAILED",
            Self::AmbiguousKey => "AMBIGUOUS_KEY",
            Self::LoginBusy => "LOGIN_BUSY",
            Self::DuplicateKey => "DUPLICATE_KEY",
            Self::CheckViolation => "CHECK_VIOLATION",
            Self::ForeignKey => "FOREIGN_KEY",
            Self::NotNull => "NOT_NULL",
            Self::DatabaseExists => "DATABASE_EXISTS",
            Self::DatabaseNotFound => "DATABASE_NOT_FOUND",
            Self::NoDatabaseSelected => "NO_DATABASE_SELECTED",
            Self::TableExists => "TABLE_EXISTS",
            Self::TableNotFound => "TABLE_NOT_FOUND",
            Self::ColumnExists => "COLUMN_EXISTS",
            Self::ColumnNotFound => "COLUMN_NOT_FOUND",
            Self::IndexExists => "INDEX_EXISTS",
            Self::IndexNotFound => "INDEX_NOT_FOUND",
            Self::SchemaMismatch => "SCHEMA_MISMATCH",
            Self::DependencyExists => "DEPENDENCY_EXISTS",
            Self::MigrationMismatch => "MIGRATION_MISMATCH",
            Self::ShuttingDown => "SHUTTING_DOWN",
            Self::Cancelled => "CANCELLED",
            Self::OutboxFull => "OUTBOX_FULL",
            Self::AuditFull => "AUDIT_FULL",
            Self::MaintenanceBusy => "MAINTENANCE_BUSY",
            Self::TempLimit => "TEMP_LIMIT",
            Self::MetadataLimit => "METADATA_LIMIT",
            Self::QueryLimit => "QUERY_LIMIT",
            Self::TransientLimit => "TRANSIENT_LIMIT",
            Self::DecodedLimit => "DECODED_LIMIT",
            Self::Denied => "DENIED",
            Self::Unknown => "UNKNOWN",
            Self::Conflict => "CONFLICT",
            Self::CursorExpired => "CURSOR_EXPIRED",
            Self::ReceiptExpired => "RECEIPT_EXPIRED",
            _ => "INVALID",
        }
    }
}
#[macro_export]
macro_rules! fail{($($arg:tt)*)=>{return Err($crate::Error::Invalid(format!($($arg)*)))}}
