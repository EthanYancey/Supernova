use std::fmt::{Debug, Formatter};

use serde_json::Value;

use crate::AliyunError;
use crate::client::Acs3Client;

const STS_ENDPOINT: &str = "https://sts.cn-shanghai.aliyuncs.com";

#[derive(Clone)]
pub struct AliyunCredentials {
    access_key_id: String,
    access_key_secret: String,
    security_token: Option<String>,
}

impl AliyunCredentials {
    pub fn from_env() -> Result<Self, AliyunError> {
        let principal_kind = std::env::var("SUPERNOVA_ALIYUN_PRINCIPAL_KIND")
            .map_err(|_| AliyunError::MissingEnvironment("SUPERNOVA_ALIYUN_PRINCIPAL_KIND"))?;
        let access_key_id = std::env::var("ALIBABA_CLOUD_ACCESS_KEY_ID")
            .map_err(|_| AliyunError::MissingEnvironment("ALIBABA_CLOUD_ACCESS_KEY_ID"))?;
        let access_key_secret = std::env::var("ALIBABA_CLOUD_ACCESS_KEY_SECRET")
            .map_err(|_| AliyunError::MissingEnvironment("ALIBABA_CLOUD_ACCESS_KEY_SECRET"))?;
        let security_token = std::env::var("ALIBABA_CLOUD_SECURITY_TOKEN")
            .ok()
            .filter(|value| !value.trim().is_empty());
        let credentials = match (principal_kind.as_str(), security_token) {
            ("ram_user", None) => Self::from_ram_user(access_key_id, access_key_secret),
            ("sts", Some(token)) => Self::from_sts(access_key_id, access_key_secret, token),
            ("ram_user", Some(_)) => Err(AliyunError::InvalidConfig(
                "ram_user credentials must not include ALIBABA_CLOUD_SECURITY_TOKEN".into(),
            )),
            ("sts", None) => Err(AliyunError::InvalidConfig(
                "sts credentials require ALIBABA_CLOUD_SECURITY_TOKEN".into(),
            )),
            _ => Err(AliyunError::InvalidConfig(
                "SUPERNOVA_ALIYUN_PRINCIPAL_KIND must be ram_user or sts; root is forbidden".into(),
            )),
        }?;
        credentials.verify_runtime_principal()?;
        Ok(credentials)
    }

    fn from_ram_user(
        access_key_id: impl Into<String>,
        access_key_secret: impl Into<String>,
    ) -> Result<Self, AliyunError> {
        Self::from_parts(access_key_id, access_key_secret, None)
    }

    fn from_sts(
        access_key_id: impl Into<String>,
        access_key_secret: impl Into<String>,
        security_token: impl Into<String>,
    ) -> Result<Self, AliyunError> {
        Self::from_parts(
            access_key_id,
            access_key_secret,
            Some(security_token.into()),
        )
    }

    #[cfg(test)]
    pub(crate) fn from_static(
        access_key_id: impl Into<String>,
        access_key_secret: impl Into<String>,
        security_token: Option<String>,
    ) -> Result<Self, AliyunError> {
        Self::from_parts(access_key_id, access_key_secret, security_token)
    }

    fn from_parts(
        access_key_id: impl Into<String>,
        access_key_secret: impl Into<String>,
        security_token: Option<String>,
    ) -> Result<Self, AliyunError> {
        let access_key_id = access_key_id.into();
        let access_key_secret = access_key_secret.into();
        validate_secret_value("access key id", &access_key_id)?;
        validate_secret_value("access key secret", &access_key_secret)?;
        if let Some(token) = &security_token {
            validate_secret_value("security token", token)?;
        }
        Ok(Self {
            access_key_id,
            access_key_secret,
            security_token,
        })
    }

    pub(crate) fn access_key_id(&self) -> &str {
        &self.access_key_id
    }

    pub(crate) fn access_key_secret(&self) -> &str {
        &self.access_key_secret
    }

    pub(crate) fn security_token(&self) -> Option<&str> {
        self.security_token.as_deref()
    }

    fn verify_runtime_principal(&self) -> Result<(), AliyunError> {
        let client = Acs3Client::new(STS_ENDPOINT, self.clone())?;
        let identity = client.request("POST", "/", "GetCallerIdentity", "2015-04-01", &[], None)?;
        validate_caller_identity(&identity)
    }
}

fn validate_caller_identity(identity: &Value) -> Result<(), AliyunError> {
    let arn = identity
        .get("Arn")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or(AliyunError::UnexpectedResponse(
            "GetCallerIdentity missing Arn",
        ))?;
    let identity_type = identity.get("IdentityType").and_then(Value::as_str);
    let is_allowed_arn = arn.contains(":user/") || arn.contains(":assumed-role/");
    if arn.ends_with(":root") || identity_type == Some("Account") || !is_allowed_arn {
        return Err(AliyunError::InvalidConfig(format!(
            "runtime principal must be a RAM user or assumed role, got {arn}"
        )));
    }
    Ok(())
}

impl Debug for AliyunCredentials {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AliyunCredentials")
            .field("access_key_id", &"[redacted]")
            .field("access_key_secret", &"[redacted]")
            .field(
                "security_token",
                &self.security_token.as_ref().map(|_| "[redacted]"),
            )
            .finish()
    }
}

fn validate_secret_value(label: &str, value: &str) -> Result<(), AliyunError> {
    if value.trim().is_empty() || value.contains(['\r', '\n']) {
        return Err(AliyunError::InvalidConfig(format!(
            "{label} must be non-empty and contain no newlines"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_never_contains_credentials() {
        let credentials = AliyunCredentials::from_static(
            "visible-access-key",
            "top-secret-value",
            Some("temporary-token".into()),
        )
        .unwrap();
        let debug = format!("{credentials:?}");
        assert!(!debug.contains("visible-access-key"));
        assert!(!debug.contains("top-secret-value"));
        assert!(!debug.contains("temporary-token"));
        assert!(debug.contains("[redacted]"));
    }

    #[test]
    fn rejects_empty_and_multiline_values() {
        assert!(AliyunCredentials::from_static("", "secret", None).is_err());
        assert!(AliyunCredentials::from_static("id", "secret\nnext", None).is_err());
        assert!(
            AliyunCredentials::from_static("id", "secret", Some("bad\r\ntoken".into())).is_err()
        );
    }

    #[test]
    fn controlled_constructors_enforce_principal_shape() {
        assert!(AliyunCredentials::from_ram_user("id", "secret").is_ok());
        assert!(AliyunCredentials::from_sts("id", "secret", "token").is_ok());
        assert!(AliyunCredentials::from_sts("id", "secret", "").is_err());
    }

    #[test]
    fn caller_identity_rejects_root_and_unknown_principals() {
        assert!(
            validate_caller_identity(&serde_json::json!({
                "Arn": "acs:ram::1234567890:root",
                "IdentityType": "Account"
            }))
            .is_err()
        );
        assert!(
            validate_caller_identity(&serde_json::json!({
                "Arn": "acs:ram::1234567890:user/supernova-runner",
                "IdentityType": "RamUser"
            }))
            .is_ok()
        );
        assert!(
            validate_caller_identity(&serde_json::json!({
                "Arn": "acs:sts::1234567890:assumed-role/supernova-runner/session",
                "IdentityType": "AssumedRoleUser"
            }))
            .is_ok()
        );
        assert!(validate_caller_identity(&serde_json::json!({})).is_err());
    }
}
