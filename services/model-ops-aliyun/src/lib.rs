mod audit;
mod client;
mod credentials;
mod distribution;
mod kms;
mod oss;
mod registry;
mod signers;
mod training;

#[cfg(test)]
mod test_support;

use thiserror::Error;

pub use audit::{ActionTrailEventPage, ActionTrailEventQuery, AliyunActionTrailClient};
pub use credentials::AliyunCredentials;
pub use distribution::{
    AliyunEasModelDistributor, EasDistributorConfig, EasRolloutObservation, EasRolloutPhase,
    EasRolloutState, RolloutBodyTemplate,
};
pub use kms::{AliyunKmsSignatureVerifier, KmsVerifierConfig};
pub use oss::{AliyunOssDataBackend, AliyunOssRetention, OssLifecycleRule, OssPartitionConfig};
pub use registry::{AliyunPaiModelRegistry, PaiModelRegistryConfig};
pub use training::{AliyunDlcTrainingBackend, DlcGateReportConfig, DlcTrainingConfig};

pub const DEFAULT_REGION_ID: &str = "cn-shanghai";
pub const DEFAULT_KMS_SIGNATURE_ALGORITHM: &str = "ECDSA_SHA_256";
pub(crate) const PROJECT_RESOURCE_PREFIX: &str = "supernova-";
pub(crate) const PROJECT_OBJECT_PREFIX: &str = "supernova/";

pub(crate) fn is_project_resource_name(value: &str) -> bool {
    value.starts_with(PROJECT_RESOURCE_PREFIX) || value.starts_with(PROJECT_OBJECT_PREFIX)
}

#[derive(Debug, Error)]
pub enum AliyunError {
    #[error("missing environment variable: {0}")]
    MissingEnvironment(&'static str),
    #[error("invalid Aliyun configuration: {0}")]
    InvalidConfig(String),
    #[error("invalid SHA-256 digest")]
    InvalidDigest,
    #[error("Aliyun operation failed: {original}; cleanup also failed: {cleanup}")]
    CleanupFailed { original: String, cleanup: String },
    #[error("HTTP transport failure: {0}")]
    Transport(String),
    #[error("Aliyun API error {status} code={code:?} request_id={request_id:?}: {message}")]
    Api {
        status: u16,
        code: Option<String>,
        message: String,
        request_id: Option<String>,
    },
    #[error("serialization failure: {0}")]
    Serialization(String),
    #[error("unexpected Aliyun response: {0}")]
    UnexpectedResponse(&'static str),
    #[error("Aliyun operation failed: {0}")]
    Operation(String),
}

pub(crate) fn validate_https_or_loopback_http(
    base_url: &str,
) -> Result<(String, String), AliyunError> {
    let trimmed = base_url.trim().trim_end_matches('/');
    let (_, raw_authority) = trimmed
        .split_once("://")
        .ok_or_else(|| AliyunError::InvalidConfig("endpoint must include a scheme".into()))?;
    if raw_authority.is_empty()
        || !raw_authority.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b':' | b'[' | b']')
        })
    {
        return Err(AliyunError::InvalidConfig(
            "endpoint authority contains unsupported characters".into(),
        ));
    }
    let parsed = url::Url::parse(trimmed)
        .map_err(|error| AliyunError::InvalidConfig(format!("invalid endpoint: {error}")))?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(AliyunError::InvalidConfig(
            "endpoint must contain only scheme, host, and optional port".into(),
        ));
    }
    let host = parsed
        .host_str()
        .filter(|host| !host.is_empty())
        .ok_or_else(|| AliyunError::InvalidConfig("endpoint host is required".into()))?;
    let loopback = host.eq_ignore_ascii_case("localhost")
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback());
    let loopback_http = parsed.scheme() == "http" && loopback;
    if parsed.scheme() != "https" && !loopback_http {
        return Err(AliyunError::InvalidConfig(
            "plain HTTP is allowed only for loopback test endpoints".into(),
        ));
    }
    let display_host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    let authority = match parsed.port() {
        Some(port) => format!("{display_host}:{port}"),
        None => display_host,
    };
    Ok((format!("{}://{authority}", parsed.scheme()), authority))
}
