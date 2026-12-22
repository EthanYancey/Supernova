use std::collections::BTreeMap;

use chrono::Utc;
use serde_json::json;
use supernova_model_ops::{DataBackend, DeletionScope};
use supernova_model_router::{MinimalDataPackage, PackageId, PackagePurpose};

use crate::credentials::AliyunCredentials;
use crate::signers::{
    OssSigningInput, canonical_query, encode_path, encode_segment, oss4_authorization,
};
use crate::{
    AliyunError, PROJECT_OBJECT_PREFIX, PROJECT_RESOURCE_PREFIX, validate_https_or_loopback_http,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OssPartitionConfig {
    pub endpoint: String,
    pub region_id: String,
    pub bucket: String,
    pub prefix: String,
    pub kms_key_id: String,
    pub path_style: bool,
}

impl OssPartitionConfig {
    pub fn aliyun(
        region_id: impl Into<String>,
        bucket: impl Into<String>,
        prefix: impl Into<String>,
        kms_key_id: impl Into<String>,
    ) -> Self {
        let region_id = region_id.into();
        Self {
            endpoint: format!("https://oss-{region_id}.aliyuncs.com"),
            region_id,
            bucket: bucket.into(),
            prefix: prefix.into(),
            kms_key_id: kms_key_id.into(),
            path_style: false,
        }
    }
}

pub struct AliyunOssDataBackend {
    inference: OssPackageStore,
    training: OssPackageStore,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OssLifecycleRule {
    pub id: String,
    pub prefix: String,
    pub days: u32,
}

struct OssLifecyclePlan {
    bucket: String,
    client: OssClient,
    rules: Vec<OssLifecycleRule>,
}

pub struct AliyunOssRetention {
    plans: Vec<OssLifecyclePlan>,
}

impl AliyunOssRetention {
    pub fn new(
        credentials: AliyunCredentials,
        inference: OssPartitionConfig,
        training: OssPartitionConfig,
    ) -> Result<Self, AliyunError> {
        validate_partition_pair(&inference, &training)?;
        let mut grouped = BTreeMap::<
            (String, String, String, bool),
            (OssPartitionConfig, Vec<OssLifecycleRule>),
        >::new();
        for (config, purpose) in [
            (inference, PackagePurpose::Inference),
            (training, PackagePurpose::Training),
        ] {
            let (endpoint, _) = validate_https_or_loopback_http(&config.endpoint)?;
            let key = (
                endpoint,
                config.region_id.clone(),
                config.bucket.clone(),
                config.path_style,
            );
            let entry = grouped
                .entry(key)
                .or_insert_with(|| (config.clone(), Vec::new()));
            entry.1.extend(retention_rules(&config, purpose));
        }
        let mut plans = Vec::with_capacity(grouped.len());
        for (_, (config, rules)) in grouped {
            let client = OssClient::new(
                credentials.clone(),
                &config.endpoint,
                &config.region_id,
                config.path_style,
            )?;
            plans.push(OssLifecyclePlan {
                bucket: config.bucket,
                client,
                rules,
            });
        }
        Ok(Self { plans })
    }

    pub fn desired_rules(&self) -> Vec<OssLifecycleRule> {
        self.plans
            .iter()
            .flat_map(|plan| plan.rules.iter().cloned())
            .collect()
    }

    pub fn apply(&self) -> Result<(), AliyunError> {
        for plan in &self.plans {
            let xml = build_lifecycle_xml(&plan.rules);
            plan.client.put_bucket_lifecycle(&plan.bucket, &xml)?;
        }
        Ok(())
    }

    pub fn fetch_policies(&self) -> Result<BTreeMap<String, String>, AliyunError> {
        let mut policies = BTreeMap::new();
        for plan in &self.plans {
            policies.insert(
                plan.bucket.clone(),
                plan.client.get_bucket_lifecycle(&plan.bucket)?,
            );
        }
        Ok(policies)
    }

    pub fn verify(&self) -> Result<(), AliyunError> {
        for plan in &self.plans {
            let xml = plan.client.get_bucket_lifecycle(&plan.bucket)?;
            if plan
                .rules
                .iter()
                .any(|rule| !lifecycle_xml_contains_rule(&xml, rule))
            {
                return Err(AliyunError::UnexpectedResponse(
                    "OSS lifecycle policy does not match Supernova retention rules",
                ));
            }
        }
        Ok(())
    }
}

impl AliyunOssDataBackend {
    pub fn new(
        credentials: AliyunCredentials,
        inference: OssPartitionConfig,
        training: OssPartitionConfig,
    ) -> Result<Self, AliyunError> {
        validate_partition_pair(&inference, &training)?;
        Ok(Self {
            inference: OssPackageStore::new(credentials.clone(), inference)?,
            training: OssPackageStore::new(credentials, training)?,
        })
    }
}

impl DataBackend for AliyunOssDataBackend {
    fn store_package(&mut self, package: &MinimalDataPackage) -> Result<(), String> {
        match package.purpose() {
            PackagePurpose::Inference => {
                if package.confirmed_for_training() {
                    return Err("inference package cannot be marked for training".into());
                }
                self.inference
                    .store_package(package)
                    .map_err(|error| error.to_string())
            }
            PackagePurpose::Training => {
                if !package.confirmed_for_training() {
                    return Err("training package requires explicit confirmation".into());
                }
                self.training
                    .store_package(package)
                    .map_err(|error| error.to_string())
            }
        }
    }

    fn delete_scope(&mut self, package_id: &PackageId, scope: DeletionScope) -> Result<(), String> {
        let mut failures = Vec::new();
        if let Err(error) = self.inference.delete_scope(package_id, scope) {
            failures.push(format!("inference: {error}"));
        }
        if let Err(error) = self.training.delete_scope(package_id, scope) {
            failures.push(format!("training: {error}"));
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }
}

struct OssPackageStore {
    client: OssClient,
    bucket: String,
    prefix: String,
    kms_key_id: String,
}

impl OssPackageStore {
    fn new(
        credentials: AliyunCredentials,
        config: OssPartitionConfig,
    ) -> Result<Self, AliyunError> {
        validate_partition_config(&config)?;
        let client = OssClient::new(
            credentials,
            &config.endpoint,
            &config.region_id,
            config.path_style,
        )?;
        Ok(Self {
            client,
            bucket: config.bucket,
            prefix: config.prefix.trim_matches('/').to_string(),
            kms_key_id: config.kms_key_id,
        })
    }

    fn store_package(&self, package: &MinimalDataPackage) -> Result<(), AliyunError> {
        let package_id = validate_object_id(package.package_id().as_str())?;
        let body = serde_json::to_vec(package)
            .map_err(|error| AliyunError::Serialization(error.to_string()))?;
        let index = serde_json::to_vec(&json!({
            "package_id": package.package_id().as_str(),
            "purpose": package.purpose(),
            "content_sha256": package.content_sha256(),
            "created_at_ms": package.created_at_ms(),
            "expires_at_ms": package.expires_at_ms()
        }))
        .map_err(|error| AliyunError::Serialization(error.to_string()))?;
        let mut writes: Vec<(&str, &[u8])> = vec![
            ("online", body.as_slice()),
            ("index", index.as_slice()),
            ("cache", index.as_slice()),
            ("backup", body.as_slice()),
        ];
        if package.purpose() == PackagePurpose::Training {
            writes.push(("queue", index.as_slice()));
        }
        let mut written: Vec<String> = Vec::new();
        for (scope, payload) in writes {
            let key = self.object_key(scope, package_id);
            if let Err(error) = self.put_immutable(&key, payload) {
                let mut cleanup_failures = Vec::new();
                for cleanup_key in written {
                    if let Err(cleanup_error) =
                        self.client.delete_object(&self.bucket, &cleanup_key)
                    {
                        cleanup_failures.push(format!("{cleanup_key}: {cleanup_error}"));
                    }
                }
                if !cleanup_failures.is_empty() {
                    return Err(AliyunError::CleanupFailed {
                        original: error.to_string(),
                        cleanup: cleanup_failures.join("; "),
                    });
                }
                return Err(error);
            }
            written.push(key.to_string());
        }
        Ok(())
    }

    fn delete_scope(
        &self,
        package_id: &PackageId,
        scope: DeletionScope,
    ) -> Result<(), AliyunError> {
        let package_id = validate_object_id(package_id.as_str())?;
        let scope = match scope {
            DeletionScope::Online => "online",
            DeletionScope::Index => "index",
            DeletionScope::Cache => "cache",
            DeletionScope::TrainingQueue => "queue",
            DeletionScope::Backup => "backup",
        };
        let key = self.object_key(scope, package_id);
        self.client.delete_object(&self.bucket, &key)?;
        if self.client.object_exists(&self.bucket, &key)? {
            return Err(AliyunError::UnexpectedResponse(
                "OSS object still exists after delete",
            ));
        }
        Ok(())
    }

    fn put_immutable(&self, key: &str, body: &[u8]) -> Result<(), AliyunError> {
        let mut headers = BTreeMap::new();
        headers.insert(
            "content-type".into(),
            "application/json; charset=utf-8".into(),
        );
        headers.insert("x-oss-forbid-overwrite".into(), "true".into());
        headers.insert("x-oss-server-side-encryption".into(), "KMS".into());
        headers.insert(
            "x-oss-server-side-encryption-key-id".into(),
            self.kms_key_id.clone(),
        );
        self.client.put_object(&self.bucket, key, body, &headers)?;
        Ok(())
    }

    fn object_key(&self, scope: &str, package_id: &str) -> String {
        format!("{}/{scope}/{package_id}.json", self.prefix)
    }
}

pub(crate) struct OssClient {
    agent: ureq::Agent,
    credentials: AliyunCredentials,
    endpoint_base: String,
    endpoint_authority: String,
    region_id: String,
    path_style: bool,
}

impl OssClient {
    pub(crate) fn new(
        credentials: AliyunCredentials,
        endpoint: &str,
        region_id: &str,
        path_style: bool,
    ) -> Result<Self, AliyunError> {
        if region_id.trim().is_empty() {
            return Err(AliyunError::InvalidConfig(
                "OSS region id is required".into(),
            ));
        }
        let (endpoint_base, endpoint_authority) = validate_https_or_loopback_http(endpoint)?;
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(std::time::Duration::from_secs(10))
            .timeout_read(std::time::Duration::from_secs(30))
            .build();
        Ok(Self {
            agent,
            credentials,
            endpoint_base,
            endpoint_authority,
            region_id: region_id.to_string(),
            path_style,
        })
    }

    fn put_object(
        &self,
        bucket: &str,
        key: &str,
        body: &[u8],
        headers: &BTreeMap<String, String>,
    ) -> Result<(), AliyunError> {
        self.send("PUT", bucket, Some(key), &[], Some(body), headers)
            .map(|_| ())
    }

    fn delete_object(&self, bucket: &str, key: &str) -> Result<(), AliyunError> {
        self.send("DELETE", bucket, Some(key), &[], None, &BTreeMap::new())
            .map(|_| ())
    }

    fn object_exists(&self, bucket: &str, key: &str) -> Result<bool, AliyunError> {
        match self.send("HEAD", bucket, Some(key), &[], None, &BTreeMap::new()) {
            Ok(_) => Ok(true),
            Err(AliyunError::Api { status: 404, .. }) => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn get_object(&self, bucket: &str, key: &str) -> Result<Vec<u8>, AliyunError> {
        self.send("GET", bucket, Some(key), &[], None, &BTreeMap::new())
    }

    pub(crate) fn put_bucket_lifecycle(
        &self,
        bucket: &str,
        lifecycle_xml: &str,
    ) -> Result<(), AliyunError> {
        let query = vec![("lifecycle".into(), String::new())];
        let headers = BTreeMap::from([("content-type".into(), "application/xml".to_string())]);
        self.send(
            "PUT",
            bucket,
            None,
            &query,
            Some(lifecycle_xml.as_bytes()),
            &headers,
        )
        .map(|_| ())
    }

    pub(crate) fn get_bucket_lifecycle(&self, bucket: &str) -> Result<String, AliyunError> {
        let query = vec![("lifecycle".into(), String::new())];
        let bytes = self.send("GET", bucket, None, &query, None, &BTreeMap::new())?;
        String::from_utf8(bytes).map_err(|error| AliyunError::Serialization(error.to_string()))
    }

    fn send(
        &self,
        method: &str,
        bucket: &str,
        key: Option<&str>,
        query: &[(String, String)],
        body: Option<&[u8]>,
        caller_headers: &BTreeMap<String, String>,
    ) -> Result<Vec<u8>, AliyunError> {
        validate_bucket_name(bucket)?;
        let now = Utc::now();
        let datetime = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date = now.to_rfc2822();
        let mut headers = caller_headers.clone();
        headers.insert("date".into(), date);
        headers.insert("x-oss-content-sha256".into(), "UNSIGNED-PAYLOAD".into());
        headers.insert("x-oss-date".into(), datetime);
        if let Some(token) = self.credentials.security_token() {
            headers.insert("x-oss-security-token".into(), token.into());
        }
        let authorization = oss4_authorization(&OssSigningInput {
            method,
            bucket,
            key: key.unwrap_or_default(),
            query,
            region_id: &self.region_id,
            headers: &headers,
            access_key_id: self.credentials.access_key_id(),
            access_key_secret: self.credentials.access_key_secret(),
        });
        headers.insert("authorization".into(), authorization);
        let url = self.request_url(bucket, key, query);
        let mut request = self.agent.request(method, &url);
        for (name, value) in &headers {
            request = request.set(name, value);
        }
        let response = match (method, body) {
            ("PUT", Some(body)) => request.send_bytes(body),
            _ => request.call(),
        };
        match response {
            Ok(response) => response
                .into_string()
                .map(|body| body.into_bytes())
                .map_err(|error| AliyunError::Transport(error.to_string())),
            Err(ureq::Error::Status(status, response)) => {
                let body = response.into_string().unwrap_or_default();
                Err(parse_oss_error(status, &body))
            }
            Err(error) => Err(AliyunError::Transport(error.to_string())),
        }
    }

    fn request_url(
        &self,
        bucket: &str,
        object: Option<&str>,
        query: &[(String, String)],
    ) -> String {
        let mut url = if self.path_style {
            let mut url = format!("{}/{}", self.endpoint_base, encode_segment(bucket));
            if let Some(object) = object {
                url.push('/');
                url.push_str(&encode_path(object));
            }
            url
        } else {
            let url = format!(
                "{}://{}.{}/{}",
                self.endpoint_base.split_once("://").unwrap().0,
                bucket,
                self.endpoint_authority,
                object.map(encode_path).unwrap_or_default()
            );
            url
        };
        let query = canonical_query(query);
        if !query.is_empty() {
            url.push('?');
            url.push_str(&query);
        }
        url
    }
}

fn validate_partition_config(config: &OssPartitionConfig) -> Result<(), AliyunError> {
    let prefix = config.prefix.trim_matches('/');
    if config.bucket.trim().is_empty()
        || config.kms_key_id.trim().is_empty()
        || prefix.is_empty()
        || prefix.contains("..")
    {
        return Err(AliyunError::InvalidConfig(
            "bucket, prefix, and KMS key id are required".into(),
        ));
    }
    validate_bucket_name(&config.bucket)?;
    if !config.bucket.starts_with(PROJECT_RESOURCE_PREFIX) {
        return Err(AliyunError::InvalidConfig(
            "OSS bucket must be dedicated to Supernova and start with supernova-".into(),
        ));
    }
    if !prefix.starts_with(PROJECT_OBJECT_PREFIX) {
        return Err(AliyunError::InvalidConfig(
            "OSS object prefix must belong to Supernova and start with supernova/".into(),
        ));
    }
    if config.kms_key_id.starts_with("alias/") {
        return Err(AliyunError::InvalidConfig(
            "KMS key id must be a concrete key id, not an alias".into(),
        ));
    }
    let _ = validate_https_or_loopback_http(&config.endpoint)?;
    Ok(())
}

fn validate_partition_pair(
    inference: &OssPartitionConfig,
    training: &OssPartitionConfig,
) -> Result<(), AliyunError> {
    validate_partition_config(inference)?;
    validate_partition_config(training)?;
    if inference.kms_key_id == training.kms_key_id {
        return Err(AliyunError::InvalidConfig(
            "inference and training partitions must use different KMS keys".into(),
        ));
    }
    if inference.bucket == training.bucket && inference.prefix == training.prefix {
        return Err(AliyunError::InvalidConfig(
            "inference and training partitions must use different bucket prefixes".into(),
        ));
    }
    Ok(())
}

fn retention_rules(config: &OssPartitionConfig, purpose: PackagePurpose) -> Vec<OssLifecycleRule> {
    let prefix = config.prefix.trim_matches('/');
    let live_days = match purpose {
        PackagePurpose::Inference => 1,
        PackagePurpose::Training => 60,
    };
    let purpose_label = match purpose {
        PackagePurpose::Inference => "inference",
        PackagePurpose::Training => "training",
    };
    let mut scopes = vec!["online", "index", "cache"];
    if purpose == PackagePurpose::Training {
        scopes.push("queue");
    }
    let mut rules = scopes
        .into_iter()
        .map(|scope| OssLifecycleRule {
            id: format!("supernova-{purpose_label}-{scope}-{live_days}d"),
            prefix: format!("{prefix}/{scope}/"),
            days: live_days,
        })
        .collect::<Vec<_>>();
    rules.push(OssLifecycleRule {
        id: format!("supernova-{purpose_label}-backup-30d"),
        prefix: format!("{prefix}/backup/"),
        days: 30,
    });
    rules
}

fn build_lifecycle_xml(rules: &[OssLifecycleRule]) -> String {
    let mut xml = String::from(r#"<LifecycleConfiguration>"#);
    for rule in rules {
        xml.push_str("<Rule><ID>");
        xml.push_str(&xml_escape(&rule.id));
        xml.push_str("</ID><Prefix>");
        xml.push_str(&xml_escape(&rule.prefix));
        xml.push_str("</Prefix><Status>Enabled</Status><Expiration><Days>");
        xml.push_str(&rule.days.to_string());
        xml.push_str("</Days></Expiration></Rule>");
    }
    xml.push_str("</LifecycleConfiguration>");
    xml
}

fn lifecycle_xml_contains_rule(xml: &str, rule: &OssLifecycleRule) -> bool {
    xml.split("<Rule>").skip(1).any(|segment| {
        let segment = segment.split("</Rule>").next().unwrap_or(segment);
        segment.contains(&format!("<ID>{}</ID>", xml_escape(&rule.id)))
            && segment.contains(&format!("<Prefix>{}</Prefix>", xml_escape(&rule.prefix)))
            && segment.contains("<Status>Enabled</Status>")
            && segment.contains(&format!("<Days>{}</Days>", rule.days))
    })
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub(crate) fn validate_bucket_name(bucket: &str) -> Result<(), AliyunError> {
    if !(3..=63).contains(&bucket.len())
        || !bucket
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        || !bucket
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        || !bucket
            .bytes()
            .last()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    {
        return Err(AliyunError::InvalidConfig(
            "OSS bucket name must be 3-63 lowercase letters, digits, or hyphens".into(),
        ));
    }
    Ok(())
}

fn validate_object_id(value: &str) -> Result<&str, AliyunError> {
    if value.is_empty()
        || value == "."
        || value == ".."
        || value
            .bytes()
            .any(|byte| !(byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')))
    {
        return Err(AliyunError::InvalidConfig(
            "package id contains unsupported object-key characters".into(),
        ));
    }
    Ok(value)
}

fn parse_oss_error(status: u16, body: &str) -> AliyunError {
    AliyunError::Api {
        status,
        code: xml_tag(body, "Code"),
        message: xml_tag(body, "Message").unwrap_or_else(|| "OSS request rejected".into()),
        request_id: xml_tag(body, "RequestId"),
    }
}

fn xml_tag(body: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = body.find(&open)? + open.len();
    let end = body[start..].find(&close)? + start;
    Some(body[start..end].to_string())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};

    use super::*;
    use crate::test_support::{TestResponse, TestServer};
    use supernova_model_router::{
        AccountId, ConsentRegistry, DeviceId, PackageRequest, TrainingEvidenceKind, TrustedClock,
    };

    fn credentials() -> AliyunCredentials {
        AliyunCredentials::from_static("test-key", "test-secret", None).unwrap()
    }

    fn config(server: &TestServer, purpose: &str, key: &str) -> OssPartitionConfig {
        config_with_endpoint(&server.base_url, purpose, key)
    }

    fn config_with_endpoint(endpoint: &str, purpose: &str, key: &str) -> OssPartitionConfig {
        OssPartitionConfig {
            endpoint: endpoint.into(),
            region_id: "cn-shanghai".into(),
            bucket: "supernova-test".into(),
            prefix: format!("supernova/{purpose}"),
            kms_key_id: key.into(),
            path_style: true,
        }
    }

    fn package(purpose: PackagePurpose) -> MinimalDataPackage {
        let mut consent = ConsentRegistry::default();
        let account = AccountId::new("account-1").unwrap();
        let kind = match purpose {
            PackagePurpose::Inference => {
                consent.enable_cloud_inference(account.clone(), 1);
                None
            }
            PackagePurpose::Training => {
                consent.grant_training(account.clone(), 1);
                Some(TrainingEvidenceKind::VerifiedCorrection)
            }
        };
        let evidence = serde_json::from_value(serde_json::json!("ev_test")).unwrap();
        consent
            .authorize_package(
                PackageRequest {
                    package_id: PackageId::new(if purpose == PackagePurpose::Inference {
                        "pkg-inference"
                    } else {
                        "pkg-training"
                    })
                    .unwrap(),
                    account_id: account,
                    device_id: DeviceId::new("device-1").unwrap(),
                    purpose,
                    source_evidence_id: evidence,
                    source_record_ids: vec!["record-1".into()],
                    opaque_payload_ref: "opaque://payload-1".into(),
                    content_sha256: "a".repeat(64),
                    training_kind: kind,
                },
                &TrustedClock::system(),
            )
            .unwrap()
    }

    #[test]
    fn rejects_shared_kms_key() {
        let server = TestServer::start(|_| TestResponse::status(204));
        let error = AliyunOssDataBackend::new(
            credentials(),
            config(&server, "inference", "key-1"),
            config(&server, "training", "key-1"),
        )
        .err()
        .unwrap();
        assert!(error.to_string().contains("different KMS keys"));
    }

    #[test]
    fn rejects_bucket_names_that_could_change_the_http_authority() {
        let server = TestServer::start(|_| TestResponse::status(204));
        let mut inference = config(&server, "inference", "key-1");
        inference.bucket = "bad/bucket@example".into();
        let error = AliyunOssDataBackend::new(
            credentials(),
            inference,
            config(&server, "training", "key-2"),
        )
        .err()
        .unwrap();
        assert!(error.to_string().contains("OSS bucket name"));

        let mut shared = config(&server, "inference", "key-1");
        shared.bucket = "yancey-blog-images".into();
        let error =
            AliyunOssDataBackend::new(credentials(), shared, config(&server, "training", "key-2"))
                .err()
                .unwrap();
        assert!(error.to_string().contains("dedicated to Supernova"));

        let mut foreign_prefix = config(&server, "inference", "key-1");
        foreign_prefix.prefix = "other-project/inference".into();
        let error = AliyunOssDataBackend::new(
            credentials(),
            foreign_prefix,
            config(&server, "training", "key-2"),
        )
        .err()
        .unwrap();
        assert!(error.to_string().contains("object prefix"));
    }

    #[test]
    fn store_uses_kms_and_forbid_overwrite() {
        let server = TestServer::start(|request| {
            if request.method == "PUT" {
                TestResponse::status(200)
            } else {
                TestResponse::status(204)
            }
        });
        let mut backend = AliyunOssDataBackend::new(
            credentials(),
            config(&server, "inference", "key-1"),
            config(&server, "training", "key-2"),
        )
        .unwrap();
        backend
            .store_package(&package(PackagePurpose::Inference))
            .unwrap();
        let requests = server.requests();
        assert_eq!(requests.len(), 4);
        assert!(requests.iter().all(|request| {
            request.method == "PUT"
                && request
                    .headers
                    .get("x-oss-server-side-encryption")
                    .is_some_and(|value| value == "KMS")
                && request
                    .headers
                    .get("x-oss-server-side-encryption-key-id")
                    .is_some_and(|value| value == "key-1")
                && request
                    .headers
                    .get("x-oss-forbid-overwrite")
                    .is_some_and(|value| value == "true")
        }));
    }

    #[test]
    fn delete_verifies_absence() {
        let delete_served = Arc::new(AtomicU16::new(0));
        let state = Arc::clone(&delete_served);
        let server = TestServer::start(move |request| {
            if request.method == "DELETE" {
                let sequence = state.fetch_add(1, Ordering::Relaxed);
                if sequence == 0 {
                    TestResponse::status(204)
                } else {
                    TestResponse::json(
                        500,
                        json!({"Code":"InternalError","Message":"delete failed"}),
                    )
                }
            } else {
                TestResponse::status(404)
            }
        });
        let mut backend = AliyunOssDataBackend::new(
            credentials(),
            config(&server, "inference", "key-1"),
            config(&server, "training", "key-2"),
        )
        .unwrap();
        let error = backend
            .delete_scope(
                &PackageId::new("pkg-inference").unwrap(),
                DeletionScope::Online,
            )
            .unwrap_err();
        assert!(error.contains("training"));
        let requests = server.requests();
        assert!(requests.iter().any(|request| request.method == "HEAD"));
        assert!(
            requests
                .iter()
                .any(|request| request.headers.contains_key("authorization"))
        );
    }

    #[test]
    fn write_failure_reports_failed_cleanup() {
        let writes = Arc::new(AtomicUsize::new(0));
        let state = Arc::clone(&writes);
        let server = TestServer::start(move |request| match request.method.as_str() {
            "PUT" => {
                let write = state.fetch_add(1, Ordering::Relaxed);
                if write == 0 {
                    TestResponse::status(200)
                } else {
                    TestResponse::json(
                        500,
                        json!({"Code": "InternalError", "Message": "write failed"}),
                    )
                }
            }
            "DELETE" => TestResponse {
                status: 500,
                headers: BTreeMap::from([("content-type".into(), "application/xml".into())]),
                body: b"<Error><Code>InternalError</Code><Message>cleanup failed</Message></Error>"
                    .to_vec(),
            },
            _ => TestResponse::status(404),
        });
        let mut backend = AliyunOssDataBackend::new(
            credentials(),
            config(&server, "inference", "key-1"),
            config(&server, "training", "key-2"),
        )
        .unwrap();
        let error = backend
            .store_package(&package(PackagePurpose::Inference))
            .unwrap_err();
        assert!(error.contains("cleanup also failed"));
        assert!(error.contains("cleanup failed"));
    }

    #[test]
    fn lifecycle_policy_groups_rules_and_verifies_server_state() {
        let inference = config_with_endpoint("http://127.0.0.1:1", "inference", "key-1");
        let training = config_with_endpoint("http://127.0.0.1:1", "training", "key-2");
        let mut rules = retention_rules(&inference, PackagePurpose::Inference);
        rules.extend(retention_rules(&training, PackagePurpose::Training));
        let expected_xml = build_lifecycle_xml(&rules);
        let server = TestServer::start(move |request| match request.method.as_str() {
            "PUT" => TestResponse::status(200),
            "GET" => TestResponse {
                status: 200,
                headers: BTreeMap::from([("content-type".into(), "application/xml".into())]),
                body: expected_xml.clone().into_bytes(),
            },
            _ => TestResponse::status(500),
        });
        let inference = config(&server, "inference", "key-1");
        let training = config(&server, "training", "key-2");
        let retention = AliyunOssRetention::new(credentials(), inference, training).unwrap();
        retention.apply().unwrap();
        let policies = retention.fetch_policies().unwrap();
        assert!(policies["supernova-test"].contains("supernova-inference-online-1d"));
        assert!(policies["supernova-test"].contains("supernova-training-backup-30d"));
        retention.verify().unwrap();
        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        assert!(
            requests
                .iter()
                .all(|request| request.target.ends_with("?lifecycle"))
        );
        assert!(
            requests
                .iter()
                .filter(|request| request.method == "PUT")
                .all(|request| !String::from_utf8_lossy(&request.body).starts_with("<?xml"))
        );
    }
}
