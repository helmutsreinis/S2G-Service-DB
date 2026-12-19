#![forbid(unsafe_code)]
mod budget;
pub use budget::StorageLimits;
mod commit;
pub use commit::CommitOptions;
mod engine;
mod events;
mod webhooks;
pub use webhooks::Registry as WebhookRegistry;
mod history;
mod login;
mod maintenance;
mod model;
mod pages;
mod pipeline;
pub use pipeline::WritePipeline;
mod pool;
mod procedure;
pub use pool::PageOptions;
mod relations;
mod security;
mod snapshots;
mod storage;
pub use storage::ReclaimOptions;
mod streams;
#[cfg(feature = "network")]
pub use webhooks::{dispatch as dispatch_webhooks, dispatch_fixture, verify_signature};
mod query;
mod record;
mod sql;
pub use engine::{AutomaticMaintenance, Database, Session, Statement};
pub mod demo;
#[cfg(feature = "network")]
pub mod http;
#[cfg(feature = "network")]
pub mod net;
pub type Result<T> = std::result::Result<T, Error>;
#[derive(Debug, thiserror::Error)]
pub enum Error {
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
            Self::ShuttingDown => "SHUTTING_DOWN",
            Self::Cancelled => "CANCELLED",
            Self::OutboxFull => "OUTBOX_FULL",
            Self::AuditFull => "AUDIT_FULL",
            Self::MaintenanceBusy => "MAINTENANCE_BUSY",
            Self::TempLimit => "TEMP_LIMIT",
            Self::MetadataLimit => "METADATA_LIMIT",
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
