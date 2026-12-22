use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{SecondsFormat, Utc};
use serde_json::Value;

use crate::credentials::AliyunCredentials;
use crate::signers::{Acs3SigningInput, acs3_authorization, canonical_query, sha256_hex};
use crate::{AliyunError, validate_https_or_loopback_http};

static NONCE_COUNTER: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Acs3Client {
    agent: ureq::Agent,
    base_url: String,
    authority: String,
    credentials: AliyunCredentials,
}

impl Acs3Client {
    pub(crate) fn new(base_url: &str, credentials: AliyunCredentials) -> Result<Self, AliyunError> {
        let (base_url, authority) = validate_https_or_loopback_http(base_url)?;
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(std::time::Duration::from_secs(10))
            .timeout_read(std::time::Duration::from_secs(30))
            .build();
        Ok(Self {
            agent,
            base_url,
            authority,
            credentials,
        })
    }

    pub(crate) fn request(
        &self,
        method: &str,
        path: &str,
        action: &str,
        version: &str,
        query: &[(String, String)],
        body: Option<&Value>,
    ) -> Result<Value, AliyunError> {
        let body_bytes = match body {
            Some(body) => serde_json::to_vec(body)
                .map_err(|error| AliyunError::Serialization(error.to_string()))?,
            None => Vec::new(),
        };
        let now = Utc::now();
        let date = now.to_rfc3339_opts(SecondsFormat::Secs, true);
        let nonce = next_nonce();
        let mut headers = BTreeMap::<String, String>::new();
        headers.insert("accept".into(), "application/json".into());
        headers.insert("host".into(), self.authority.clone());
        headers.insert("x-acs-action".into(), action.into());
        headers.insert("x-acs-content-sha256".into(), sha256_hex(&body_bytes));
        headers.insert("x-acs-date".into(), date);
        headers.insert("x-acs-signature-nonce".into(), nonce);
        headers.insert("x-acs-version".into(), version.into());
        if body.is_some() {
            headers.insert(
                "content-type".into(),
                "application/json; charset=utf-8".into(),
            );
        }
        if let Some(token) = self.credentials.security_token() {
            headers.insert(
                "x-acs-accesskey-id".into(),
                self.credentials.access_key_id().into(),
            );
            headers.insert("x-acs-security-token".into(), token.into());
        }
        let authorization = acs3_authorization(&Acs3SigningInput {
            method,
            path,
            query,
            headers: &headers,
            body: &body_bytes,
            access_key_id: self.credentials.access_key_id(),
            access_key_secret: self.credentials.access_key_secret(),
        });
        headers.insert("authorization".into(), authorization);

        let query = canonical_query(query);
        let url = if query.is_empty() {
            format!("{}{}", self.base_url, path)
        } else {
            format!("{}{}?{}", self.base_url, path, query)
        };
        let mut request = self.agent.request(method, &url);
        for (key, value) in &headers {
            request = request.set(key, value);
        }
        let response = match if method == "GET" && body_bytes.is_empty() {
            request.call()
        } else {
            request.send_bytes(&body_bytes)
        } {
            Ok(response) => response,
            Err(ureq::Error::Status(status, response)) => {
                let body = response.into_string().unwrap_or_default();
                return Err(parse_api_error(status, &body));
            }
            Err(error) => return Err(AliyunError::Transport(error.to_string())),
        };
        let body = response
            .into_string()
            .map_err(|error| AliyunError::Transport(error.to_string()))?;
        if body.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&body).map_err(|error| AliyunError::Serialization(error.to_string()))
    }
}

fn next_nonce() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let sequence = NONCE_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:x}-{sequence:x}")
}

fn parse_api_error(status: u16, body: &str) -> AliyunError {
    let parsed = serde_json::from_str::<Value>(body).ok();
    let code = parsed
        .as_ref()
        .and_then(|value| value.get("Code").or_else(|| value.get("code")))
        .and_then(Value::as_str)
        .map(str::to_string);
    let message = parsed
        .as_ref()
        .and_then(|value| value.get("Message").or_else(|| value.get("message")))
        .and_then(Value::as_str)
        .filter(|message| !message.trim().is_empty())
        .unwrap_or("request rejected")
        .to_string();
    let request_id = parsed
        .as_ref()
        .and_then(|value| value.get("RequestId").or_else(|| value.get("requestId")))
        .and_then(Value::as_str)
        .map(str::to_string);
    AliyunError::Api {
        status,
        code,
        message,
        request_id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_validation_rejects_remote_plain_http() {
        assert!(
            Acs3Client::new(
                "http://kms.cn-shanghai.aliyuncs.com",
                AliyunCredentials::from_static("id", "secret", None).unwrap()
            )
            .is_err()
        );
    }

    #[test]
    fn endpoint_validation_accepts_https_and_loopback() {
        let credentials = AliyunCredentials::from_static("id", "secret", None).unwrap();
        assert!(
            Acs3Client::new("https://kms.cn-shanghai.aliyuncs.com", credentials.clone()).is_ok()
        );
        assert!(Acs3Client::new("http://127.0.0.1:1234", credentials).is_ok());
    }

    #[test]
    fn endpoint_validation_rejects_authority_ambiguity() {
        let credentials = AliyunCredentials::from_static("id", "secret", None).unwrap();
        for endpoint in [
            "https://user@kms.cn-shanghai.aliyuncs.com",
            "https://kms.cn-shanghai.aliyuncs.com/path",
            "https://kms.cn-shanghai.aliyuncs.com?x=1",
            "https://kms.cn-shanghai.aliyuncs.com#fragment",
            "https://kms.cn-shanghai.aliyuncs.com\\evil",
            "https://kms.cn-shanghai.aliyuncs.com:99999",
        ] {
            assert!(
                Acs3Client::new(endpoint, credentials.clone()).is_err(),
                "{endpoint}"
            );
        }
    }
}
