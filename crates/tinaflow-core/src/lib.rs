pub mod config;
pub mod history;
pub mod state;
pub mod uninstall;
pub mod xdg;

pub use config::{Config, ConfigError, SttConfig, SttEngine};
pub use history::{DeliveryStatus, HistoryEntry, HistoryError, HistoryStore};
pub use state::{DictationEvent, DictationState};
pub use uninstall::{execute_uninstall, plan_uninstall, UninstallOptions, UninstallPlan};
pub use xdg::XdgPaths;

use std::{env, error::Error};

use tracing_subscriber::EnvFilter;

#[derive(Debug, thiserror::Error)]
pub enum TracingError {
    #[error("invalid default tracing filter: {0}")]
    InvalidFilter(#[from] tracing_subscriber::filter::ParseError),
    #[error("failed to initialize tracing: {0}")]
    Initialization(#[from] Box<dyn Error + Send + Sync>),
}

pub fn init_tracing(default_filter: &str) -> Result<(), TracingError> {
    let filter = tracing_filter(
        env::var(EnvFilter::DEFAULT_ENV).ok().as_deref(),
        default_filter,
    )?;
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .try_init()?;
    Ok(())
}

fn tracing_filter(
    rust_log: Option<&str>,
    default_filter: &str,
) -> Result<EnvFilter, tracing_subscriber::filter::ParseError> {
    if let Some(filter) = rust_log.filter(|filter| !filter.trim().is_empty()) {
        if let Ok(filter) = EnvFilter::try_new(filter) {
            return Ok(filter);
        }
    }
    EnvFilter::try_new(default_filter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_rust_log_and_falls_back_to_the_default() {
        let default = "warn,tinaflow_core=debug";
        assert_eq!(
            tracing_filter(Some("info"), default).unwrap().to_string(),
            "info"
        );
        for rust_log in [None, Some(""), Some("[")] {
            assert_eq!(
                tracing_filter(rust_log, default).unwrap().to_string(),
                EnvFilter::try_new(default).unwrap().to_string()
            );
        }
        assert!(tracing_filter(None, "[").is_err());
    }
}
