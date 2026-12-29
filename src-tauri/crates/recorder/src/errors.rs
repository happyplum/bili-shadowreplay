use thiserror::Error;

#[derive(Error, Debug)]
pub enum RecorderError {
    #[error("IO error: {0}")]
    IoError(#[from] std::io::Error),
    #[error("Invalid cookies")]
    InvalidCookies,
    #[error("API error: {error}")]
    ApiError { error: String },
    #[error("Invalid value")]
    InvalidValue,
    #[error("Invalid response")]
    InvalidResponse,
    #[error("Invalid response json: {resp}")]
    InvalidResponseJson { resp: serde_json::Value },
    #[error("Invalid response status: {status}")]
    InvalidResponseStatus { status: reqwest::StatusCode },
    #[error("Upload error: {err}")]
    UploadError { err: String },
    #[error("Client error: {0}")]
    ClientError(#[from] reqwest::Error),
    #[error("Security control error")]
    SecurityControlError,
}
