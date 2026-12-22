use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};
use supernova_model_ops::{
    GateReport, SignatureVerifier, TrainingBackend, TrainingJobId, TrainingPoll,
};
use supernova_model_router::PackageId;

use crate::client::Acs3Client;
use crate::oss::{OssClient, validate_bucket_name};
use crate::signers::{encode_segment, sha256_hex};
use crate::{
    AliyunCredentials, AliyunError, DEFAULT_REGION_ID, PROJECT_OBJECT_PREFIX,
    PROJECT_RESOURCE_PREFIX,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DlcGateReportConfig {
    pub endpoint: String,
    pub region_id: String,
    pub bucket: String,
    pub prefix: String,
    pub path_style: bool,
}

impl DlcGateReportConfig {
    pub fn aliyun(bucket: impl Into<String>, prefix: impl Into<String>) -> Self {
        Self {
            endpoint: format!("https://oss-{DEFAULT_REGION_ID}.aliyuncs.com"),
            region_id: DEFAULT_REGION_ID.into(),
            bucket: bucket.into(),
            prefix: prefix.into(),
            path_style: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DlcTrainingConfig {
    pub endpoint: String,
    pub workspace_id: String,
    pub template_id: String,
    pub template_version: u32,
    pub priority: u8,
    pub job_max_running_time_minutes: u32,
    pub benchmark_id: String,
    pub gate_report: DlcGateReportConfig,
}

impl DlcTrainingConfig {
    pub fn aliyun(
        workspace_id: impl Into<String>,
        template_id: impl Into<String>,
        template_version: u32,
        benchmark_id: impl Into<String>,
        gate_report: DlcGateReportConfig,
    ) -> Self {
        Self {
            endpoint: format!("https://pai-dlc.{DEFAULT_REGION_ID}.aliyuncs.com"),
            workspace_id: workspace_id.into(),
            template_id: template_id.into(),
            template_version,
            priority: 5,
            job_max_running_time_minutes: 120,
            benchmark_id: benchmark_id.into(),
            gate_report,
        }
    }
}

pub struct AliyunDlcTrainingBackend {
    client: Acs3Client,
    oss: OssClient,
    config: DlcTrainingConfig,
    provider_jobs: BTreeMap<TrainingJobId, String>,
    gate_verifier: Option<Box<dyn SignatureVerifier>>,
}

impl AliyunDlcTrainingBackend {
    pub fn new(
        credentials: AliyunCredentials,
        config: DlcTrainingConfig,
    ) -> Result<Self, AliyunError> {
        validate_config(&config)?;
        let client = Acs3Client::new(&config.endpoint, credentials.clone())?;
        let oss = OssClient::new(
            credentials,
            &config.gate_report.endpoint,
            &config.gate_report.region_id,
            config.gate_report.path_style,
        )?;
        Ok(Self {
            client,
            oss,
            config,
            provider_jobs: BTreeMap::new(),
            gate_verifier: None,
        })
    }

    pub fn with_gate_verifier(mut self, verifier: impl SignatureVerifier + 'static) -> Self {
        self.gate_verifier = Some(Box::new(verifier));
        self
    }

    pub fn restore_provider_job(
        &mut self,
        job_id: TrainingJobId,
        provider_job_id: impl Into<String>,
    ) -> Result<(), AliyunError> {
        let provider_job_id = provider_job_id.into();
        if provider_job_id.trim().is_empty() {
            return Err(AliyunError::InvalidConfig(
                "DLC provider job id must not be empty".into(),
            ));
        }
        if let Some(existing) = self.provider_jobs.get(&job_id)
            && existing != &provider_job_id
        {
            return Err(AliyunError::InvalidConfig(format!(
                "DLC job {job_id} is already mapped to another provider id"
            )));
        }
        self.provider_jobs.insert(job_id, provider_job_id);
        Ok(())
    }

    pub fn provider_jobs(&self) -> BTreeMap<TrainingJobId, String> {
        self.provider_jobs.clone()
    }

    fn provider_job_id(&self, job_id: &TrainingJobId) -> Result<&str, String> {
        self.provider_jobs
            .get(job_id)
            .map(String::as_str)
            .ok_or_else(|| format!("unknown DLC provider job mapping for {job_id}"))
    }

    fn gate_report_key(&self, job_id: &TrainingJobId) -> String {
        format!(
            "{}/gates/{}.json",
            self.config.gate_report.prefix.trim_matches('/'),
            sha256_hex(job_id.as_str().as_bytes())
        )
    }
}

#[derive(Deserialize)]
struct DlcGateEvidence {
    job_id: String,
    gates: GateReport,
    signature: String,
}

impl TrainingBackend for AliyunDlcTrainingBackend {
    fn start(&mut self, job_id: &TrainingJobId, packages: &[PackageId]) -> Result<(), String> {
        if packages.is_empty() {
            return Err("DLC training requires at least one confirmed package".into());
        }
        if self.gate_verifier.is_none() {
            return Err("DLC training requires a trusted gate report verifier".into());
        }
        if self.provider_jobs.contains_key(job_id) {
            return Err(format!("DLC job {job_id} has already been started"));
        }
        let package_ids = packages.iter().map(ToString::to_string).collect::<Vec<_>>();
        let package_ids_json =
            serde_json::to_string(&package_ids).map_err(|error| error.to_string())?;
        let gate_report_key = self.gate_report_key(job_id);
        let body = json!({
            "DisplayName": format!("supernova-{}", provider_display_name(job_id.as_str())),
            "Envs": {
                "SUPERNOVA_BENCHMARK_ID": self.config.benchmark_id,
                "SUPERNOVA_GATE_REPORT_KEY": gate_report_key,
                "SUPERNOVA_JOB_ID": job_id.as_str(),
                "SUPERNOVA_PACKAGE_IDS_JSON": package_ids_json,
                "SUPERNOVA_SPLIT": "training"
            },
            "JobMaxRunningTimeMinutes": self.config.job_max_running_time_minutes,
            "Priority": self.config.priority,
            "TemplateId": self.config.template_id,
            "TemplateVersion": self.config.template_version,
            "WorkspaceId": self.config.workspace_id
        });
        let response = self
            .client
            .request(
                "POST",
                "/api/v1/jobs",
                "CreateJob",
                "2020-12-03",
                &[],
                Some(&body),
            )
            .map_err(|error| error.to_string())?;
        let provider_job_id = response
            .get("JobId")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| "CreateJob response did not include JobId".to_string())?
            .to_string();
        self.provider_jobs.insert(job_id.clone(), provider_job_id);
        Ok(())
    }

    fn poll(&mut self, job_id: &TrainingJobId) -> Result<TrainingPoll, String> {
        let provider_job_id = self.provider_job_id(job_id)?.to_string();
        let path = format!("/api/v1/jobs/{}", encode_segment(&provider_job_id));
        let response = match self
            .client
            .request("GET", &path, "GetJob", "2020-12-03", &[], None)
        {
            Ok(response) => response,
            Err(error) if is_retryable(&error) => {
                return Ok(TrainingPoll::Retryable {
                    message: error.to_string(),
                });
            }
            Err(error) => return Err(error.to_string()),
        };
        let status = response
            .get("Status")
            .and_then(Value::as_str)
            .ok_or_else(|| "GetJob response did not include Status".to_string())?;
        match status {
            "Succeeded" => {
                let key = self.gate_report_key(job_id);
                let bytes = match self.oss.get_object(&self.config.gate_report.bucket, &key) {
                    Ok(bytes) => bytes,
                    Err(error) if is_retryable(&error) => {
                        return Ok(TrainingPoll::Retryable {
                            message: error.to_string(),
                        });
                    }
                    Err(error) => {
                        return Err(format!("failed to read DLC gate report {key}: {error}"));
                    }
                };
                let evidence: DlcGateEvidence = serde_json::from_slice(&bytes)
                    .map_err(|error| format!("invalid DLC gate report {key}: {error}"))?;
                if evidence.job_id != job_id.as_str()
                    || evidence.gates.benchmark_id != self.config.benchmark_id
                {
                    return Err(format!(
                        "DLC gate report {key} is not bound to this job and benchmark"
                    ));
                }
                let digest = gate_signature_digest(&evidence.job_id, &evidence.gates);
                let verifier = self
                    .gate_verifier
                    .as_ref()
                    .ok_or_else(|| "DLC gate verifier is not configured".to_string())?;
                if !verifier.verify(&digest, &evidence.signature) {
                    return Err(format!("DLC gate report {key} signature was rejected"));
                }
                if !evidence.gates.all_passed() {
                    return Err(format!(
                        "DLC gate report {key} did not satisfy the frozen release gates"
                    ));
                }
                Ok(TrainingPoll::Completed(evidence.gates))
            }
            "Pending" | "Creating" | "Running" | "Restarting" | "Stopping" => {
                Ok(TrainingPoll::Pending)
            }
            "Failed" | "Stopped" => {
                let reason = response
                    .get("ReasonMessage")
                    .and_then(Value::as_str)
                    .unwrap_or("DLC job did not succeed");
                Err(format!("DLC job {provider_job_id} {status}: {reason}"))
            }
            other => Err(format!(
                "DLC job {provider_job_id} returned unknown status {other}"
            )),
        }
    }

    fn cancel(&mut self, job_id: &TrainingJobId, _reason: &str) -> Result<(), String> {
        // DLC StopJob has no reason field; ModelOps retains the caller reason in audit state.
        let provider_job_id = self.provider_job_id(job_id)?.to_string();
        let path = format!("/api/v1/jobs/{}/stop", encode_segment(&provider_job_id));
        self.client
            .request("POST", &path, "StopJob", "2020-12-03", &[], None)
            .map_err(|error| error.to_string())?;
        Ok(())
    }
}

fn is_retryable(error: &AliyunError) -> bool {
    matches!(
        error,
        AliyunError::Transport(_)
            | AliyunError::Api {
                status: 429 | 500..=599,
                ..
            }
    )
}

fn gate_signature_digest(job_id: &str, gates: &GateReport) -> String {
    let payload = format!(
        "supernova-gate-v1\n{}\n{}\n{}\n{}\n{}",
        job_id,
        gates.benchmark_id,
        gates.benchmark_passed,
        gates.regression_passed,
        gates.privacy_security_passed
    );
    sha256_hex(payload.as_bytes())
}

fn validate_config(config: &DlcTrainingConfig) -> Result<(), AliyunError> {
    if config.workspace_id.trim().is_empty()
        || config.template_id.trim().is_empty()
        || config.benchmark_id.trim().is_empty()
        || config.template_version == 0
        || config.job_max_running_time_minutes == 0
        || !(1..=9).contains(&config.priority)
        || config.gate_report.region_id.trim().is_empty()
        || config.gate_report.prefix.trim_matches('/').is_empty()
    {
        return Err(AliyunError::InvalidConfig(
            "DLC workspace, template, benchmark, version, priority, timeout, and gate report location are required".into(),
        ));
    }
    validate_bucket_name(&config.gate_report.bucket)?;
    if !config
        .gate_report
        .bucket
        .starts_with(PROJECT_RESOURCE_PREFIX)
    {
        return Err(AliyunError::InvalidConfig(
            "DLC gate report bucket must be dedicated to Supernova and start with supernova-"
                .into(),
        ));
    }
    if !config
        .gate_report
        .prefix
        .trim_matches('/')
        .starts_with(PROJECT_OBJECT_PREFIX)
    {
        return Err(AliyunError::InvalidConfig(
            "DLC gate report prefix must belong to Supernova and start with supernova/".into(),
        ));
    }
    Ok(())
}

fn provider_display_name(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '_' | '.' | '-') {
                character
            } else {
                '_'
            }
        })
        .take(80)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::test_support::{TestResponse, TestServer};
    use supernova_model_ops::DeterministicSignatureVerifier;
    use supernova_model_router::PackageId;

    fn credentials() -> AliyunCredentials {
        AliyunCredentials::from_static("test-key", "test-secret", None).unwrap()
    }

    fn config(endpoint: String) -> DlcTrainingConfig {
        DlcTrainingConfig {
            endpoint: endpoint.clone(),
            workspace_id: "ws-1".into(),
            template_id: "tmpl-1".into(),
            template_version: 3,
            priority: 5,
            job_max_running_time_minutes: 60,
            benchmark_id: "frozen-300".into(),
            gate_report: DlcGateReportConfig {
                endpoint,
                region_id: "cn-shanghai".into(),
                bucket: "supernova-test".into(),
                prefix: "supernova/training".into(),
                path_style: true,
            },
        }
    }

    fn backend(
        credentials: AliyunCredentials,
        config: DlcTrainingConfig,
    ) -> AliyunDlcTrainingBackend {
        AliyunDlcTrainingBackend::new(credentials, config)
            .unwrap()
            .with_gate_verifier(DeterministicSignatureVerifier)
    }

    fn signed_evidence(job_id: &str, gates: Value) -> Value {
        let gates: GateReport = serde_json::from_value(gates).unwrap();
        let signature = format!("valid:{}", gate_signature_digest(job_id, &gates));
        json!({
            "job_id": job_id,
            "gates": gates,
            "signature": signature
        })
    }

    fn gate_object_key(job_id: &str) -> String {
        format!(
            "supernova/training/gates/{}.json",
            sha256_hex(job_id.as_bytes())
        )
    }

    fn gate_path(job_id: &str) -> String {
        format!("/supernova-test/{}", gate_object_key(job_id))
    }

    #[test]
    fn maps_pending_to_success_and_rejects_failed_status() {
        let polls = Arc::new(AtomicUsize::new(0));
        let state = Arc::clone(&polls);
        let gate_path = gate_path("train-1");
        let server = TestServer::start(move |request| {
            if request.method == "GET" && request.target == gate_path {
                return TestResponse::json(
                    200,
                    signed_evidence(
                        "train-1",
                        json!({
                            "benchmark_id": "frozen-300",
                            "benchmark_passed": true,
                            "regression_passed": true,
                            "privacy_security_passed": true
                        }),
                    ),
                );
            }
            match (request.method.as_str(), request.target.as_str()) {
                ("POST", "/api/v1/jobs") => TestResponse::json(200, json!({"JobId": "dlc-1"})),
                ("GET", "/api/v1/jobs/dlc-1") => {
                    let poll = state.fetch_add(1, Ordering::Relaxed);
                    let status = match poll {
                        0 => "Running",
                        1 => "Succeeded",
                        _ => "Failed",
                    };
                    TestResponse::json(
                        200,
                        json!({"Status": status, "ReasonMessage": "gate failed"}),
                    )
                }
                ("POST", "/api/v1/jobs/dlc-1/stop") => {
                    TestResponse::json(200, json!({"RequestId": "r"}))
                }
                _ => TestResponse::status(500),
            }
        });
        let mut backend = backend(credentials(), config(server.base_url.clone()));
        let job_id = TrainingJobId::new("train-1").unwrap();
        backend
            .start(&job_id, &[PackageId::new("pkg-1").unwrap()])
            .unwrap();
        assert_eq!(backend.poll(&job_id).unwrap(), TrainingPoll::Pending);
        let completed = backend.poll(&job_id).unwrap();
        assert!(matches!(
            completed,
            TrainingPoll::Completed(GateReport {
                ref benchmark_id,
                benchmark_passed: true,
                regression_passed: true,
                privacy_security_passed: true,
            }) if benchmark_id == "frozen-300"
        ));
        assert!(backend.poll(&job_id).is_err());
        backend.cancel(&job_id, "test").unwrap();
        let requests = server.requests();
        assert_eq!(
            requests[0].headers.get("x-acs-action").map(String::as_str),
            Some("CreateJob")
        );
        let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(body["Envs"]["SUPERNOVA_PACKAGE_IDS_JSON"], "[\"pkg-1\"]");
        assert_eq!(
            body["Envs"]["SUPERNOVA_GATE_REPORT_KEY"],
            gate_object_key("train-1")
        );
        assert_eq!(
            requests
                .last()
                .unwrap()
                .headers
                .get("x-acs-action")
                .map(String::as_str),
            Some("StopJob")
        );
    }

    #[test]
    fn rejects_empty_package_set() {
        let server = TestServer::start(|_| TestResponse::status(500));
        let mut backend = backend(credentials(), config(server.base_url.clone()));
        let job_id = TrainingJobId::new("train-1").unwrap();
        assert!(backend.start(&job_id, &[]).is_err());
        assert!(server.requests().is_empty());
    }

    #[test]
    fn rejects_non_dedicated_gate_report_bucket() {
        let mut config = config("http://127.0.0.1:1".into());
        config.gate_report.bucket = "shared-company-bucket".into();
        assert!(AliyunDlcTrainingBackend::new(credentials(), config).is_err());

        let mut prefix_config = self::config("http://127.0.0.1:1".into());
        prefix_config.gate_report.prefix = "other-project/gates".into();
        assert!(AliyunDlcTrainingBackend::new(credentials(), prefix_config).is_err());
    }

    #[test]
    fn succeeded_job_requires_valid_structured_gate_report() {
        let gate_path = gate_path("train-2");
        let server = TestServer::start(move |request| {
            if request.method == "GET" && request.target == gate_path {
                return TestResponse::json(
                    200,
                    signed_evidence(
                        "train-2",
                        json!({
                            "benchmark_id": "frozen-300",
                            "benchmark_passed": true,
                            "regression_passed": false,
                            "privacy_security_passed": true
                        }),
                    ),
                );
            }
            match request.target.as_str() {
                "/api/v1/jobs" => TestResponse::json(200, json!({"JobId": "dlc-2"})),
                "/api/v1/jobs/dlc-2" => TestResponse::json(200, json!({"Status": "Succeeded"})),
                _ => TestResponse::status(404),
            }
        });
        let mut backend = backend(credentials(), config(server.base_url.clone()));
        let job_id = TrainingJobId::new("train-2").unwrap();
        backend
            .start(&job_id, &[PackageId::new("pkg-2").unwrap()])
            .unwrap();
        assert!(backend.poll(&job_id).is_err());
    }

    #[test]
    fn gate_report_must_be_bound_to_the_requested_job() {
        let gate_path = gate_path("train-bound");
        let server = TestServer::start(move |request| {
            if request.method == "GET" && request.target == gate_path {
                return TestResponse::json(
                    200,
                    signed_evidence(
                        "another-job",
                        json!({
                            "benchmark_id": "frozen-300",
                            "benchmark_passed": true,
                            "regression_passed": true,
                            "privacy_security_passed": true
                        }),
                    ),
                );
            }
            match request.target.as_str() {
                "/api/v1/jobs" => TestResponse::json(200, json!({"JobId": "dlc-bound"})),
                "/api/v1/jobs/dlc-bound" => TestResponse::json(200, json!({"Status": "Succeeded"})),
                _ => TestResponse::status(404),
            }
        });
        let mut backend = backend(credentials(), config(server.base_url.clone()));
        let job_id = TrainingJobId::new("train-bound").unwrap();
        backend
            .start(&job_id, &[PackageId::new("pkg-bound").unwrap()])
            .unwrap();
        assert!(backend.poll(&job_id).is_err());
    }

    #[test]
    fn unsigned_or_forged_gate_report_is_rejected() {
        let gate_path = gate_path("train-forged");
        let server = TestServer::start(move |request| {
            if request.method == "GET" && request.target == gate_path {
                return TestResponse::json(
                    200,
                    json!({
                        "job_id": "train-forged",
                        "gates": {
                            "benchmark_id": "frozen-300",
                            "benchmark_passed": true,
                            "regression_passed": true,
                            "privacy_security_passed": true
                        },
                        "signature": "forged-signature"
                    }),
                );
            }
            match request.target.as_str() {
                "/api/v1/jobs" => TestResponse::json(200, json!({"JobId": "dlc-forged"})),
                "/api/v1/jobs/dlc-forged" => {
                    TestResponse::json(200, json!({"Status": "Succeeded"}))
                }
                _ => TestResponse::status(404),
            }
        });
        let mut backend = backend(credentials(), config(server.base_url.clone()));
        let job_id = TrainingJobId::new("train-forged").unwrap();
        backend
            .start(&job_id, &[PackageId::new("pkg-forged").unwrap()])
            .unwrap();
        assert!(backend.poll(&job_id).is_err());
    }

    #[test]
    fn transient_provider_error_is_retryable() {
        let server = TestServer::start(|request| match request.target.as_str() {
            "/api/v1/jobs" => TestResponse::json(200, json!({"JobId": "dlc-retry"})),
            "/api/v1/jobs/dlc-retry" => TestResponse::json(
                503,
                json!({"Code": "ServiceUnavailable", "Message": "try later"}),
            ),
            _ => TestResponse::status(500),
        });
        let mut backend = backend(credentials(), config(server.base_url.clone()));
        let job_id = TrainingJobId::new("train-retry").unwrap();
        backend
            .start(&job_id, &[PackageId::new("pkg-retry").unwrap()])
            .unwrap();
        assert!(matches!(
            backend.poll(&job_id).unwrap(),
            TrainingPoll::Retryable { .. }
        ));
    }

    #[test]
    fn provider_job_mapping_can_be_restored_after_restart() {
        let server = TestServer::start(|_| TestResponse::status(500));
        let mut backend = backend(credentials(), config(server.base_url.clone()));
        let job_id = TrainingJobId::new("train-restored").unwrap();
        backend
            .restore_provider_job(job_id.clone(), "dlc-existing")
            .unwrap();
        assert_eq!(
            backend.provider_jobs().get(&job_id).map(String::as_str),
            Some("dlc-existing")
        );
        assert!(
            backend
                .restore_provider_job(job_id, "different-job")
                .is_err()
        );
    }
}
