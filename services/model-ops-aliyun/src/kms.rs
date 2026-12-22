use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;
use supernova_model_ops::SignatureVerifier;

use crate::client::Acs3Client;
use crate::{AliyunCredentials, AliyunError, DEFAULT_KMS_SIGNATURE_ALGORITHM, DEFAULT_REGION_ID};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KmsVerifierConfig {
    pub endpoint: String,
    pub key_id: String,
    pub key_version_id: String,
    pub algorithm: String,
}

impl KmsVerifierConfig {
    pub fn aliyun_ecdsa(key_id: impl Into<String>, key_version_id: impl Into<String>) -> Self {
        Self {
            endpoint: format!("https://kms.{DEFAULT_REGION_ID}.aliyuncs.com"),
            key_id: key_id.into(),
            key_version_id: key_version_id.into(),
            algorithm: DEFAULT_KMS_SIGNATURE_ALGORITHM.into(),
        }
    }
}

pub struct AliyunKmsSignatureVerifier {
    client: Acs3Client,
    config: KmsVerifierConfig,
}

impl AliyunKmsSignatureVerifier {
    pub fn new(
        credentials: AliyunCredentials,
        config: KmsVerifierConfig,
    ) -> Result<Self, AliyunError> {
        validate_config(&config)?;
        let client = Acs3Client::new(&config.endpoint, credentials)?;
        Ok(Self { client, config })
    }
}

impl SignatureVerifier for AliyunKmsSignatureVerifier {
    fn verify(&self, artifact_sha256: &str, signature: &str) -> bool {
        let Ok(digest) = decode_sha256(artifact_sha256) else {
            return false;
        };
        if STANDARD.decode(signature).is_err() {
            return false;
        }
        let query = vec![
            ("Algorithm".into(), self.config.algorithm.clone()),
            ("Digest".into(), STANDARD.encode(digest)),
            ("KeyId".into(), self.config.key_id.clone()),
            ("KeyVersionId".into(), self.config.key_version_id.clone()),
            ("Value".into(), signature.to_string()),
        ];
        let response =
            self.client
                .request("POST", "/", "AsymmetricVerify", "2016-01-20", &query, None);
        matches!(response, Ok(value) if response_value(&value) == Some(true))
    }
}

fn validate_config(config: &KmsVerifierConfig) -> Result<(), AliyunError> {
    if config.key_id.trim().is_empty()
        || config.key_version_id.trim().is_empty()
        || config.algorithm.trim().is_empty()
    {
        return Err(AliyunError::InvalidConfig(
            "KMS key id, key version id, and algorithm are required".into(),
        ));
    }
    Ok(())
}

fn decode_sha256(value: &str) -> Result<Vec<u8>, AliyunError> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(AliyunError::InvalidDigest);
    }
    hex::decode(value).map_err(|_| AliyunError::InvalidDigest)
}

fn response_value(value: &Value) -> Option<bool> {
    value.get("Value").and_then(Value::as_bool)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::test_support::{TestResponse, TestServer};

    fn credentials() -> AliyunCredentials {
        AliyunCredentials::from_static("test-key", "test-secret", None).unwrap()
    }

    fn query(target: &str) -> BTreeMap<String, String> {
        let query = target.split_once('?').map(|(_, query)| query).unwrap_or("");
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn verification_maps_only_true_to_success() {
        let server = TestServer::start(|request| {
            let query = query(&request.target);
            let value = query
                .get("Value")
                .is_some_and(|value| value == "dHJ1ZQ%3D%3D");
            TestResponse::json(200, serde_json::json!({ "Value": value }))
        });
        let verifier = AliyunKmsSignatureVerifier::new(
            credentials(),
            KmsVerifierConfig {
                endpoint: server.base_url.clone(),
                key_id: "key-id".into(),
                key_version_id: "key-version".into(),
                algorithm: "ECDSA_SHA_256".into(),
            },
        )
        .unwrap();
        let digest = "a".repeat(64);
        assert!(verifier.verify(&digest, "dHJ1ZQ=="));
        assert!(!verifier.verify(&digest, "ZmFsc2U="));
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].target.split('?').next(), Some("/"));
        assert_eq!(
            requests[0].headers.get("x-acs-action").map(String::as_str),
            Some("AsymmetricVerify")
        );
        assert_eq!(
            requests[0].headers.get("x-acs-version").map(String::as_str),
            Some("2016-01-20")
        );
    }

    #[test]
    fn invalid_inputs_and_api_errors_fail_closed() {
        let server = TestServer::start(|_| {
            TestResponse::json(
                403,
                serde_json::json!({
                    "Code": "Forbidden",
                    "Message": "KMS service is not enabled",
                    "RequestId": "req-1"
                }),
            )
        });
        let verifier = AliyunKmsSignatureVerifier::new(
            credentials(),
            KmsVerifierConfig {
                endpoint: server.base_url.clone(),
                key_id: "key-id".into(),
                key_version_id: "key-version".into(),
                algorithm: "ECDSA_SHA_256".into(),
            },
        )
        .unwrap();
        assert!(!verifier.verify("short", "dHJ1ZQ=="));
        assert!(!verifier.verify(&"a".repeat(64), "not-base64"));
        assert!(server.requests().is_empty());
        assert!(!verifier.verify(&"a".repeat(64), "dHJ1ZQ=="));
        assert_eq!(server.requests().len(), 1);
    }
}
