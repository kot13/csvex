use thiserror::Error;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("duckdb: {0}")]
    DuckDb(String),

    #[error("io: {0}")]
    Io(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("result too large: {rows} rows (max {max_rows})")]
    ResultTooLarge { rows: u64, max_rows: u64 },

    #[error("engine stopped")]
    Stopped,

    #[error("cancelled")]
    Cancelled,
}

impl From<duckdb::Error> for EngineError {
    fn from(value: duckdb::Error) -> Self {
        Self::DuckDb(value.to_string())
    }
}

impl From<std::io::Error> for EngineError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value.to_string())
    }
}

pub type EngineResult<T> = Result<T, EngineError>;
