use serde_json::{Value, json};
use supernova_model_ops::{ModelRegistryStore, ModelRelease, ReleaseStatus};

use crate::client::Acs3Client;
use crate::signers::encode_segment;
use crate::{
    AliyunCredentials, AliyunError, DEFAULT_REGION_ID, PROJECT_OBJECT_PREFIX,
    PROJECT_RESOURCE_PREFIX,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaiModelRegistryConfig {
    pub endpoint: String,
    pub region_id: String,
    pub workspace_id: String,
    pub model_name: String,
    pub artifact_uri_prefix: String,
}

impl PaiModelRegistryConfig {
    pub fn aliyun(
        workspace_id: impl Into<String>,
        model_name: impl Into<String>,
        artifact_uri_prefix: impl Into<String>,
    ) -> Self {
        Self {
            endpoint: format!("https://aiworkspace.{DEFAULT_REGION_ID}.aliyuncs.com"),
            region_id: DEFAULT_REGION_ID.into(),
            workspace_id: workspace_id.into(),
            model_name: model_name.into(),
            artifact_uri_prefix: artifact_uri_prefix.into(),
        }
    }
}

pub struct AliyunPaiModelRegistry {
    client: Acs3Client,
    config: PaiModelRegistryConfig,
    model_id: Option<String>,
}

impl AliyunPaiModelRegistry {
    pub fn new(
        credentials: AliyunCredentials,
        config: PaiModelRegistryConfig,
    ) -> Result<Self, AliyunError> {
        validate_config(&config)?;
        let client = Acs3Client::new(&config.endpoint, credentials)?;
        Ok(Self {
            client,
            config,
            model_id: None,
        })
    }

    fn resolve_model_id(&mut self) -> Result<String, AliyunError> {
        if let Some(model_id) = &self.model_id {
            return Ok(model_id.clone());
        }
        let query = vec![
            ("ModelName".into(), self.config.model_name.clone()),
            ("PageNumber".into(), "1".into()),
            ("PageSize".into(), "10".into()),
            ("WorkspaceId".into(), self.config.workspace_id.clone()),
        ];
        let response = self.client.request(
            "GET",
            "/api/v1/models",
            "ListModels",
            "2021-02-04",
            &query,
            None,
        )?;
        if let Some(model_id) = find_model_id(&response, &self.config.model_name) {
            self.model_id = Some(model_id.clone());
            return Ok(model_id);
        }
        let body = json!({
            "Accessibility": "PRIVATE",
            "Domain": "cv",
            "ExtraInfo": {"SupernovaManaged": true},
            "ModelDescription": "Supernova generated structure model candidates",
            "ModelName": self.config.model_name,
            "ModelType": "Checkpoint",
            "Origin": "Supernova",
            "Task": "ui-structure",
            "WorkspaceId": self.config.workspace_id
        });
        let response = self.client.request(
            "POST",
            "/api/v1/models",
            "CreateModel",
            "2021-02-04",
            &[],
            Some(&body),
        )?;
        let model_id = non_empty_string(&response, "ModelId").ok_or(
            AliyunError::UnexpectedResponse("CreateModel missing ModelId"),
        )?;
        self.model_id = Some(model_id.clone());
        Ok(model_id)
    }

    fn version_exists(&self, model_id: &str, version_name: &str) -> Result<bool, AliyunError> {
        let query = vec![
            ("PageNumber".into(), "1".into()),
            ("PageSize".into(), "10".into()),
            ("VersionName".into(), version_name.into()),
        ];
        let path = format!("/api/v1/models/{}/versions", encode_segment(model_id));
        let response = self.client.request(
            "GET",
            &path,
            "ListModelVersions",
            "2021-02-04",
            &query,
            None,
        )?;
        Ok(response
            .get("Versions")
            .and_then(Value::as_array)
            .is_some_and(|versions| {
                versions.iter().any(|version| {
                    version.get("VersionName").and_then(Value::as_str) == Some(version_name)
                })
            }))
    }

    fn update_version(
        &self,
        model_id: &str,
        version_name: &str,
        release: &ModelRelease,
    ) -> Result<(), AliyunError> {
        let path = format!(
            "/api/v1/models/{}/versions/{}",
            encode_segment(model_id),
            encode_segment(version_name)
        );
        let body = version_update_body(release);
        self.client.request(
            "PUT",
            &path,
            "UpdateModelVersion",
            "2021-02-04",
            &[],
            Some(&body),
        )?;
        Ok(())
    }
}

impl ModelRegistryStore for AliyunPaiModelRegistry {
    fn store_release(&mut self, release: &ModelRelease) -> Result<(), String> {
        if release.artifact_sha256.len() != 64
            || !release
                .artifact_sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err("model artifact digest must be a 64-character SHA-256".into());
        }
        let model_id = self.resolve_model_id().map_err(|error| error.to_string())?;
        let version_name = provider_version_name(release);
        if self
            .version_exists(&model_id, &version_name)
            .map_err(|error| error.to_string())?
        {
            return self
                .update_version(&model_id, &version_name, release)
                .map_err(|error| error.to_string());
        }
        let path = format!("/api/v1/models/{}/versions", encode_segment(&model_id));
        let body = version_create_body(
            release,
            &version_name,
            &self.config.region_id,
            &self.config.workspace_id,
            &self.config.artifact_uri_prefix,
        );
        self.client
            .request(
                "POST",
                &path,
                "CreateModelVersion",
                "2021-02-04",
                &[],
                Some(&body),
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }
}

fn validate_config(config: &PaiModelRegistryConfig) -> Result<(), AliyunError> {
    if config.workspace_id.trim().is_empty()
        || config.model_name.trim().is_empty()
        || config.artifact_uri_prefix.trim().is_empty()
    {
        return Err(AliyunError::InvalidConfig(
            "PAI workspace id, model name, and artifact URI prefix are required".into(),
        ));
    }
    if !config.model_name.starts_with(PROJECT_RESOURCE_PREFIX) {
        return Err(AliyunError::InvalidConfig(
            "PAI model name must be dedicated to Supernova and start with supernova-".into(),
        ));
    }
    let artifact_location = config
        .artifact_uri_prefix
        .strip_prefix("oss://")
        .and_then(|value| value.split_once('/'));
    if !artifact_location.is_some_and(|(bucket, prefix)| {
        bucket.starts_with(PROJECT_RESOURCE_PREFIX)
            && prefix
                .trim_start_matches('/')
                .starts_with(PROJECT_OBJECT_PREFIX)
    }) {
        return Err(AliyunError::InvalidConfig(
            "PAI artifact URI must use oss://supernova-*/supernova/".into(),
        ));
    }
    Ok(())
}

fn find_model_id(response: &Value, model_name: &str) -> Option<String> {
    response
        .get("Models")
        .and_then(Value::as_array)?
        .iter()
        .find(|model| model.get("ModelName").and_then(Value::as_str) == Some(model_name))
        .and_then(|model| model.get("ModelId"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn non_empty_string(response: &Value, key: &str) -> Option<String> {
    response
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
}

fn provider_version_name(release: &ModelRelease) -> String {
    let raw = release.model_version.as_str();
    if is_pai_version_name(raw) {
        return raw.to_string();
    }
    format!("1.0.0_{}", &release.artifact_sha256[..12])
}

fn is_pai_version_name(value: &str) -> bool {
    let mut parts = value.split('.');
    let Some(major) = parts.next() else {
        return false;
    };
    let Some(minor) = parts.next() else {
        return false;
    };
    let Some(patch) = parts.next() else {
        return false;
    };
    parts.next().is_none()
        && !major.is_empty()
        && !minor.is_empty()
        && major.bytes().all(|byte| byte.is_ascii_digit())
        && minor.bytes().all(|byte| byte.is_ascii_digit())
        && patch.starts_with(|character: char| character.is_ascii_digit())
        && patch
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

struct ReleaseMetadata {
    approval_status: &'static str,
    label: &'static str,
}

fn release_metadata(status: ReleaseStatus) -> ReleaseMetadata {
    match status {
        ReleaseStatus::Candidate => ReleaseMetadata {
            approval_status: "Pending",
            label: "candidate",
        },
        ReleaseStatus::Signed => ReleaseMetadata {
            approval_status: "Approved",
            label: "signed",
        },
        ReleaseStatus::Canary => ReleaseMetadata {
            approval_status: "Approved",
            label: "canary",
        },
        ReleaseStatus::Active => ReleaseMetadata {
            approval_status: "Approved",
            label: "active",
        },
        ReleaseStatus::Standby => ReleaseMetadata {
            approval_status: "Approved",
            label: "standby",
        },
        ReleaseStatus::RolledBack => ReleaseMetadata {
            approval_status: "Pending",
            label: "rolled_back",
        },
        ReleaseStatus::Revoked => ReleaseMetadata {
            approval_status: "Rejected",
            label: "revoked",
        },
    }
}

fn extra_info(release: &ModelRelease) -> Value {
    json!({
        "ArtifactSha256": release.artifact_sha256,
        "BenchmarkId": release.gates.benchmark_id,
        "BenchmarkPassed": release.gates.benchmark_passed,
        "CanaryPercent": release.canary_percent,
        "PrivacySecurityPassed": release.gates.privacy_security_passed,
        "RegressionPassed": release.gates.regression_passed,
        "SourceJob": release.source_job.as_str(),
        "SupernovaManaged": true,
        "SupernovaModelVersion": release.model_version.as_str(),
        "SupernovaStatus": release.status,
    })
}

fn metrics(release: &ModelRelease) -> Value {
    json!({
        "benchmark_passed": if release.gates.benchmark_passed { 1.0 } else { 0.0 },
        "privacy_security_passed": if release.gates.privacy_security_passed { 1.0 } else { 0.0 },
        "regression_passed": if release.gates.regression_passed { 1.0 } else { 0.0 },
    })
}

fn version_update_body(release: &ModelRelease) -> Value {
    let metadata = release_metadata(release.status);
    json!({
        "ApprovalStatus": metadata.approval_status,
        "ExtraInfo": extra_info(release),
        "Metrics": metrics(release),
        "VersionDescription": format!(
            "Supernova {} release {}",
            release.model_version.as_str(),
            metadata.label
        )
    })
}

fn version_create_body(
    release: &ModelRelease,
    version_name: &str,
    region_id: &str,
    workspace_id: &str,
    artifact_uri_prefix: &str,
) -> Value {
    let metadata = release_metadata(release.status);
    json!({
        "ApprovalStatus": metadata.approval_status,
        "ExtraInfo": extra_info(release),
        "FormatType": "OfflineModel",
        "FrameworkType": "PyTorch",
        "Metrics": metrics(release),
        "SourceId": format!(
            "region={region_id},workspaceId={workspace_id},kind=ServiceJob,id={}",
            release.source_job.as_str()
        ),
        "SourceType": "Custom",
        "Uri": format!(
            "{}/{}.tar.gz",
            artifact_uri_prefix.trim_end_matches('/'),
            version_name
        ),
        "VersionDescription": format!("Supernova release {}", release.model_version.as_str()),
        "VersionName": version_name
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::test_support::{TestResponse, TestServer};
    use supernova_model_ops::{GateReport, ModelVersion, TrainingJobId};

    fn credentials() -> AliyunCredentials {
        AliyunCredentials::from_static("test-key", "test-secret", None).unwrap()
    }

    fn release(status: ReleaseStatus, signature: Option<String>) -> ModelRelease {
        ModelRelease {
            model_version: ModelVersion::new("release-2026-12").unwrap(),
            artifact_sha256: "b".repeat(64),
            source_job: TrainingJobId::new("train-1").unwrap(),
            gates: GateReport {
                benchmark_id: "frozen-300".into(),
                benchmark_passed: true,
                regression_passed: true,
                privacy_security_passed: true,
            },
            signature,
            status,
            canary_percent: None,
        }
    }

    #[test]
    fn creates_model_and_version_then_updates_existing_version() {
        let version_calls = Arc::new(AtomicUsize::new(0));
        let state = Arc::clone(&version_calls);
        let server = TestServer::start(move |request| {
            match (request.method.as_str(), request.target.as_str()) {
                (
                    "GET",
                    "/api/v1/models?ModelName=supernova-ui&PageNumber=1&PageSize=10&WorkspaceId=ws-1",
                ) => TestResponse::json(200, json!({"Models": [], "TotalCount": 0})),
                ("POST", "/api/v1/models") => {
                    TestResponse::json(200, json!({"ModelId": "model-1", "RequestId": "r1"}))
                }
                ("GET", target) if target.starts_with("/api/v1/models/model-1/versions?") => {
                    let exists = state.load(Ordering::Relaxed) > 0;
                    let versions = if exists {
                        json!([{"VersionName": "1.0.0_bbbbbbbbbbbb"}])
                    } else {
                        json!([])
                    };
                    TestResponse::json(
                        200,
                        json!({"Versions": versions, "TotalCount": versions.as_array().unwrap().len()}),
                    )
                }
                ("POST", "/api/v1/models/model-1/versions") => {
                    state.fetch_add(1, Ordering::Relaxed);
                    TestResponse::json(200, json!({"VersionName": "1.0.0_bbbbbbbbbbbb"}))
                }
                ("PUT", "/api/v1/models/model-1/versions/1.0.0_bbbbbbbbbbbb") => {
                    TestResponse::json(200, json!({"RequestId": "r5"}))
                }
                _ => TestResponse::status(500),
            }
        });
        let mut registry = AliyunPaiModelRegistry::new(
            credentials(),
            PaiModelRegistryConfig {
                endpoint: server.base_url.clone(),
                region_id: "cn-shanghai".into(),
                workspace_id: "ws-1".into(),
                model_name: "supernova-ui".into(),
                artifact_uri_prefix:
                    "oss://supernova-models.oss-cn-shanghai.aliyuncs.com/supernova/models".into(),
            },
        )
        .unwrap();
        registry
            .store_release(&release(ReleaseStatus::Candidate, None))
            .unwrap();
        registry
            .store_release(&release(ReleaseStatus::Signed, Some("c2lnbmF0dXJl".into())))
            .unwrap();
        let requests = server.requests();
        assert_eq!(requests.len(), 6);
        assert_eq!(
            requests[1].headers.get("x-acs-action").map(String::as_str),
            Some("CreateModel")
        );
        assert_eq!(
            requests[3].headers.get("x-acs-action").map(String::as_str),
            Some("CreateModelVersion")
        );
        assert_eq!(
            requests[5].headers.get("x-acs-action").map(String::as_str),
            Some("UpdateModelVersion")
        );
        let created: Value = serde_json::from_slice(&requests[3].body).unwrap();
        assert_eq!(created["ApprovalStatus"], "Pending");
        assert_eq!(created["FrameworkType"], "PyTorch");
        assert!(
            created["Uri"]
                .as_str()
                .unwrap()
                .starts_with("oss://supernova-models.")
        );
        let updated: Value = serde_json::from_slice(&requests[5].body).unwrap();
        assert_eq!(updated["ApprovalStatus"], "Approved");
        assert_eq!(updated["ExtraInfo"]["SupernovaStatus"], "signed");
    }

    #[test]
    fn invalid_artifact_digest_is_rejected_locally() {
        let server = TestServer::start(|_| TestResponse::status(500));
        let mut registry = AliyunPaiModelRegistry::new(
            credentials(),
            PaiModelRegistryConfig {
                endpoint: server.base_url.clone(),
                region_id: "cn-shanghai".into(),
                workspace_id: "ws-1".into(),
                model_name: "supernova-ui".into(),
                artifact_uri_prefix:
                    "oss://supernova-models.oss-cn-shanghai.aliyuncs.com/supernova/models".into(),
            },
        )
        .unwrap();
        let mut invalid = release(ReleaseStatus::Candidate, None);
        invalid.artifact_sha256 = "short".into();
        assert!(registry.store_release(&invalid).is_err());
        assert!(server.requests().is_empty());
    }

    #[test]
    fn rejects_other_project_model_or_artifact_bucket_before_writes() {
        let server = TestServer::start(|_| TestResponse::status(500));
        let mut foreign_model = PaiModelRegistryConfig {
            endpoint: server.base_url.clone(),
            region_id: "cn-shanghai".into(),
            workspace_id: "ws-1".into(),
            model_name: "gantt-dashboard".into(),
            artifact_uri_prefix:
                "oss://supernova-models.oss-cn-shanghai.aliyuncs.com/supernova/models".into(),
        };
        assert!(AliyunPaiModelRegistry::new(credentials(), foreign_model.clone()).is_err());

        foreign_model.model_name = "supernova-ui".into();
        foreign_model.artifact_uri_prefix = "oss://shared-company-bucket/models".into();
        assert!(AliyunPaiModelRegistry::new(credentials(), foreign_model.clone()).is_err());

        foreign_model.artifact_uri_prefix =
            "oss://supernova-models.oss-cn-shanghai.aliyuncs.com/other-project/models".into();
        assert!(AliyunPaiModelRegistry::new(credentials(), foreign_model).is_err());
        assert!(server.requests().is_empty());
    }
}
