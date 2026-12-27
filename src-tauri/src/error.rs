use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("file not found: {0}")]
    NotFound(String),

    #[error("unsupported format: {0} (supported: .pdf, .docx, .png, .jpg, .jpeg)")]
    UnsupportedFormat(String),

    #[error("corrupt or invalid PDF (missing %PDF- header): {0}")]
    InvalidPdf(String),

    #[error("LibreOffice was not found. Install LibreOffice to print .docx files, or remove .docx files from the batch.")]
    MissingLibreOffice,

    #[error("conversion failed for {path}: {reason}")]
    Conversion { path: String, reason: String },

    #[error("printer not found: {0}")]
    PrinterNotFound(String),

    #[error("spooler job did not finish within {0}s (printer offline or jammed?)")]
    SpoolTimeout(u64),

    #[error("print dispatch failed: {0}")]
    PrintDispatch(String),

    #[error("{0}")]
    Message(String),

    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl AppError {
    pub fn msg(s: impl Into<String>) -> Self {
        AppError::Message(s.into())
    }
}

pub type AppResult<T> = Result<T, AppError>;
