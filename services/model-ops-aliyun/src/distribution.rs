use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use supernova_model_ops::{ModelDistributor, ModelVersion};

use crate::client::Acs3Client;
use crate::signers::encode_segment;
use crate::{AliyunCredentials, AliyunError, DEFAULT_REGION_ID, PROJECT_RESOURCE_PREFIX};

const ACTIVE_MODEL_LABEL: &str = "supernova-active-model";
const CANARY_MODEL_LABEL: &str = "supernova-canary-model";
const CANARY_PERCENT_LABEL: &str = "supernova-canary-percent";
const MODEL_PLACEHOLDER: &str = "${MODEL_VERSION}";
const PERCENT_PLACEHOLDER: &str = "${PERCENT}";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EasDistributorConfig {
    pub endpoint: String,
    pub region_id: String,
    pub service_name: String,
    pub initial_active_version: i32,
    pub initial_active_model: Option<String>,
    pub model_versions: BTreeMap<String, i32>,
    pub rollout_body_template: Option<RolloutBodyTemplate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RolloutBodyTemplate(Value);

impl RolloutBodyTemplate {
    pub fn new(template: Value) -> Result<Self, AliyunError> {
        if !template_contains(&template, MODEL_PLACEHOLDER)
            || !template_contains(&template, PERCENT_PLACEHOLDER)
        {
            return Err(AliyunError::InvalidConfig(
                "EAS rollout template must contain ${MODEL_VERSION} and ${PERCENT}".into(),
            ));
        }
        Ok(Self(template))
    }

    fn render(&self, model: &str, percent: u8) -> Value {
        substitute_rollout(&self.0, model, percent)
    }
}

impl EasDistributorConfig {
    pub fn aliyun(
        region_id: impl Into<String>,
        service_name: impl Into<String>,
        initial_active_version: i32,
    ) -> Self {
        Self {
            endpoint: format!("https://pai-eas.{DEFAULT_REGION_ID}.aliyuncs.com"),
            region_id: region_id.into(),
            service_name: service_name.into(),
            initial_active_version,
            initial_active_model: None,
            model_versions: BTreeMap::new(),
            rollout_body_template: None,
        }
    }

    pub fn map_model(&mut self, model: impl Into<String>, eas_version: i32) {
        self.model_versions.insert(model.into(), eas_version);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EasRolloutState {
    pub active_version: i32,
    pub active_model: Option<String>,
    pub previous_active_version: Option<i32>,
    pub previous_active_model: Option<String>,
    pub canary_model: Option<String>,
    pub canary_percent: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EasRolloutPhase {
    Pending,
    Running,
    Paused,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EasRolloutObservation {
    pub phase: EasRolloutPhase,
    pub current_revision: Option<i32>,
    pub update_revision: Option<i32>,
    pub updated_replicas: Option<i32>,
    pub total_replicas: Option<i32>,
}

impl EasRolloutObservation {
    pub fn is_healthy_completed(&self) -> bool {
        self.phase == EasRolloutPhase::Completed
    }

    pub fn is_terminal(&self) -> bool {
        matches!(
            self.phase,
            EasRolloutPhase::Completed | EasRolloutPhase::Failed
        )
    }
}

pub struct AliyunEasModelDistributor {
    client: Acs3Client,
    config: EasDistributorConfig,
    active_version: i32,
    active_model: Option<String>,
    previous_active_version: Option<i32>,
    previous_active_model: Option<String>,
    canary_model: Option<String>,
    canary_percent: Option<u8>,
}

impl AliyunEasModelDistributor {
    pub fn new(
        credentials: AliyunCredentials,
        config: EasDistributorConfig,
    ) -> Result<Self, AliyunError> {
        validate_config(&config)?;
        let client = Acs3Client::new(&config.endpoint, credentials)?;
        Ok(Self {
            client,
            active_version: config.initial_active_version,
            active_model: config.initial_active_model.clone(),
            previous_active_version: None,
            previous_active_model: None,
            canary_model: None,
            canary_percent: None,
            config,
        })
    }

    pub fn rollout_state(&self) -> EasRolloutState {
        EasRolloutState {
            active_version: self.active_version,
            active_model: self.active_model.clone(),
            previous_active_version: self.previous_active_version,
            previous_active_model: self.previous_active_model.clone(),
            canary_model: self.canary_model.clone(),
            canary_percent: self.canary_percent,
        }
    }

    /// Reads current rollout status without changing local or remote state.
    pub fn observe_rollout(&self) -> Result<EasRolloutObservation, AliyunError> {
        let response = self.client.request(
            "GET",
            &self.service_path("rollout"),
            "DescribeServiceRollout",
            "2021-07-01",
            &[],
            None,
        )?;
        parse_rollout_observation(&response)
    }

    /// Reconciles a remote Failed rollout through the existing rollback path.
    ///
    /// The returned observation is the pre-rollback snapshot that triggered
    /// reconciliation. Non-Failed phases are returned without state mutation.
    pub fn reconcile_rollout(&mut self) -> Result<EasRolloutObservation, AliyunError> {
        let observation = self.observe_rollout()?;
        if observation.phase != EasRolloutPhase::Failed {
            return Ok(observation);
        }
        let rollback_model = self
            .canary_model
            .clone()
            .or_else(|| self.previous_active_version.and(self.active_model.clone()));
        let Some(model_name) = rollback_model else {
            return Err(AliyunError::Operation(
                "failed EAS rollout has no rollback target".into(),
            ));
        };
        let model = ModelVersion::new(&model_name).map_err(|error| {
            AliyunError::InvalidConfig(format!("invalid EAS model name: {error}"))
        })?;
        self.rollback(&model).map_err(|error| {
            AliyunError::Operation(format!("automatic EAS rollback failed: {error}"))
        })?;
        Ok(observation)
    }

    pub fn restore_rollout_state(&mut self, state: EasRolloutState) -> Result<(), AliyunError> {
        if state.active_version <= 0
            || state
                .previous_active_version
                .is_some_and(|version| version <= 0)
            || state
                .previous_active_version
                .is_some_and(|version| version >= state.active_version)
            || state
                .canary_percent
                .is_some_and(|percent| !(1..=99).contains(&percent))
            || state.canary_model.is_some() != state.canary_percent.is_some()
        {
            return Err(AliyunError::InvalidConfig(
                "restored EAS state contains invalid versions or canary fields".into(),
            ));
        }
        if let Some(model) = state.active_model.as_deref()
            && self.config.model_versions.get(model) != Some(&state.active_version)
        {
            return Err(AliyunError::InvalidConfig(
                "restored active model does not match the active EAS version".into(),
            ));
        }
        if state.previous_active_version.is_some() != state.previous_active_model.is_some() {
            return Err(AliyunError::InvalidConfig(
                "restored previous active version and model must be provided together".into(),
            ));
        }
        if let (Some(version), Some(model)) = (
            state.previous_active_version,
            state.previous_active_model.as_deref(),
        ) && self.config.model_versions.get(model) != Some(&version)
        {
            return Err(AliyunError::InvalidConfig(
                "restored previous model does not match the previous EAS version".into(),
            ));
        }
        if let Some(model) = state.canary_model.as_deref()
            && !self.config.model_versions.contains_key(model)
        {
            return Err(AliyunError::InvalidConfig(
                "restored canary model is not mapped to an EAS version".into(),
            ));
        }
        self.active_version = state.active_version;
        self.active_model = state.active_model;
        self.previous_active_version = state.previous_active_version;
        self.previous_active_model = state.previous_active_model;
        self.canary_model = state.canary_model;
        self.canary_percent = state.canary_percent;
        Ok(())
    }

    fn model_version(&self, model: &ModelVersion) -> Result<i32, String> {
        self.config
            .model_versions
            .get(model.as_str())
            .copied()
            .ok_or_else(|| format!("no EAS version mapped for model {model}"))
    }

    fn service_path(&self, suffix: &str) -> String {
        format!(
            "/api/v2/services/{}/{}/{suffix}",
            encode_segment(&self.config.region_id),
            encode_segment(&self.config.service_name)
        )
    }

    fn update_labels(&self, labels: Value) -> Result<(), String> {
        let path = self.service_path("label");
        self.client
            .request(
                "PUT",
                &path,
                "UpdateServiceLabel",
                "2021-07-01",
                &[],
                Some(&json!({"Labels": labels})),
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    fn update_version(&self, version: i32) -> Result<(), String> {
        if version <= 0 {
            return Err("EAS service version must be positive".into());
        }
        let path = self.service_path("version");
        self.client
            .request(
                "PUT",
                &path,
                "UpdateServiceVersion",
                "2021-07-01",
                &[],
                Some(&json!({"Version": version})),
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    fn restore_after_promote_failure(&self, previous_version: i32) -> Result<(), String> {
        let mut failures = Vec::new();
        if let Err(error) = self.delete_rollout() {
            failures.push(format!("remove rollout failed: {error}"));
        }
        if let Err(error) = self.update_version(previous_version) {
            failures.push(format!("restore EAS version failed: {error}"));
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }

    fn prepare_rollout_body(&self, model: &str, percent: u8) -> Result<Value, String> {
        let template = self.config.rollout_body_template.as_ref().ok_or_else(|| {
            "EAS rollout body template is required for canary release".to_string()
        })?;
        Ok(template.render(model, percent))
    }

    fn post_rollout(&self, body: &Value) -> Result<(), String> {
        let path = self.service_path("rollout");
        self.client
            .request(
                "POST",
                &path,
                "CreateServiceRollout",
                "2021-07-01",
                &[],
                Some(body),
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    fn delete_rollout(&self) -> Result<(), String> {
        let path = self.service_path("rollout");
        self.client
            .request(
                "DELETE",
                &path,
                "DeleteServiceRollout",
                "2021-07-01",
                &[],
                None,
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    fn current_labels(&self) -> Value {
        rollout_labels(
            self.active_model.as_deref(),
            self.canary_model.as_deref(),
            self.canary_percent.unwrap_or(0),
        )
    }
}

impl ModelDistributor for AliyunEasModelDistributor {
    fn set_canary(&mut self, model: &ModelVersion, percent: u8) -> Result<(), String> {
        if !(1..=99).contains(&percent) {
            return Err("canary percent must be between 1 and 99".into());
        }
        self.model_version(model)?;
        let rollout_body = self.prepare_rollout_body(model.as_str(), percent)?;
        let previous_labels = self.current_labels();
        self.update_labels(rollout_labels(
            self.active_model.as_deref(),
            Some(model.as_str()),
            percent,
        ))?;
        if let Err(rollout_error) = self.post_rollout(&rollout_body) {
            return Err(with_compensation(
                rollout_error,
                "restore EAS labels",
                self.update_labels(previous_labels),
            ));
        }
        self.canary_model = Some(model.as_str().to_string());
        self.canary_percent = Some(percent);
        Ok(())
    }

    fn promote(&mut self, model: &ModelVersion) -> Result<(), String> {
        let eas_version = self.model_version(model)?;
        let previous_version = self.active_version;
        if eas_version <= previous_version {
            return Err("promote target EAS version must be newer than the active version".into());
        }
        let promote_body = self.prepare_rollout_body(model.as_str(), 100)?;
        self.post_rollout(&promote_body)?;
        if let Err(label_error) = self.update_labels(rollout_labels(Some(model.as_str()), None, 0))
        {
            return Err(with_compensation(
                label_error,
                "restore previous EAS state",
                self.restore_after_promote_failure(previous_version),
            ));
        }
        self.previous_active_version = Some(previous_version);
        self.previous_active_model = self.active_model.clone();
        self.active_version = eas_version;
        self.active_model = Some(model.as_str().to_string());
        self.canary_model = None;
        self.canary_percent = None;
        Ok(())
    }

    fn rollback(&mut self, model: &ModelVersion) -> Result<(), String> {
        if self.canary_model.as_deref() == Some(model.as_str()) {
            let previous_canary_model = self.canary_model.clone();
            let previous_canary_percent = self.canary_percent;
            self.delete_rollout()?;
            if let Err(label_error) =
                self.update_labels(rollout_labels(self.active_model.as_deref(), None, 0))
            {
                let compensation = match (previous_canary_model, previous_canary_percent) {
                    (Some(model), Some(percent)) => self
                        .prepare_rollout_body(&model, percent)
                        .and_then(|body| self.post_rollout(&body)),
                    _ => Ok(()),
                };
                return Err(with_compensation(
                    label_error,
                    "restore EAS rollout",
                    compensation,
                ));
            }
            self.canary_model = None;
            self.canary_percent = None;
            return Ok(());
        }
        if self.active_model.as_deref() != Some(model.as_str()) {
            return Err(format!("model {model} is neither active nor canary"));
        }
        let Some(previous_version) = self.previous_active_version else {
            return Err("no previous EAS version is available for rollback".into());
        };
        let current_version = self.active_version;
        if previous_version >= current_version {
            return Err(
                "rollback target EAS version must be smaller than the active version".into(),
            );
        }
        self.update_version(previous_version)?;
        let previous_model = self.previous_active_model.clone();
        if let Err(label_error) =
            self.update_labels(rollout_labels(previous_model.as_deref(), None, 0))
        {
            return Err(with_compensation(
                label_error,
                "restore EAS version",
                self.update_version(current_version),
            ));
        }
        self.active_version = previous_version;
        self.active_model = previous_model;
        self.previous_active_version = None;
        self.previous_active_model = None;
        self.canary_model = None;
        self.canary_percent = None;
        Ok(())
    }
}

fn rollout_labels(active: Option<&str>, canary: Option<&str>, percent: u8) -> Value {
    json!({
        ACTIVE_MODEL_LABEL: active.unwrap_or("none"),
        CANARY_MODEL_LABEL: canary.unwrap_or("none"),
        CANARY_PERCENT_LABEL: percent.to_string()
    })
}

fn parse_rollout_observation(response: &Value) -> Result<EasRolloutObservation, AliyunError> {
    let status = response
        .pointer("/Rollout/Status")
        .and_then(Value::as_object)
        .ok_or(AliyunError::UnexpectedResponse(
            "EAS DescribeServiceRollout response missing Rollout.Status",
        ))?;
    let phase = match status.get("Phase").and_then(Value::as_str) {
        Some("Pending") => EasRolloutPhase::Pending,
        Some("Running") => EasRolloutPhase::Running,
        Some("Paused") => EasRolloutPhase::Paused,
        Some("Completed") => EasRolloutPhase::Completed,
        Some("Failed") => EasRolloutPhase::Failed,
        Some(_) => {
            return Err(AliyunError::UnexpectedResponse("unknown EAS rollout phase"));
        }
        None => {
            return Err(AliyunError::UnexpectedResponse(
                "EAS rollout status missing Phase",
            ));
        }
    };
    Ok(EasRolloutObservation {
        phase,
        current_revision: optional_non_negative_i32(status, "CurrentRevision")?,
        update_revision: optional_non_negative_i32(status, "UpdateRevision")?,
        updated_replicas: optional_non_negative_i32(status, "UpdatedReplicas")?,
        total_replicas: optional_non_negative_i32(status, "TotalReplicas")?,
    })
}

fn optional_non_negative_i32(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<i32>, AliyunError> {
    let Some(value) = object.get(key) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_i64()
        .and_then(|number| i32::try_from(number).ok())
        .filter(|number| *number >= 0)
        .map(Some)
        .ok_or(AliyunError::UnexpectedResponse(
            "EAS rollout numeric field must be a non-negative int32",
        ))
}

fn with_compensation(error: String, action: &str, compensation: Result<(), String>) -> String {
    match compensation {
        Ok(()) => error,
        Err(compensation_error) => {
            format!("{error}; {action} failed: {compensation_error}")
        }
    }
}

fn template_contains(value: &Value, placeholder: &str) -> bool {
    match value {
        Value::String(text) => text.contains(placeholder),
        Value::Array(values) => values
            .iter()
            .any(|value| template_contains(value, placeholder)),
        Value::Object(values) => values
            .values()
            .any(|value| template_contains(value, placeholder)),
        _ => false,
    }
}

fn substitute_rollout(value: &Value, model: &str, percent: u8) -> Value {
    match value {
        Value::String(text) => Value::String(
            text.replace(MODEL_PLACEHOLDER, model)
                .replace(PERCENT_PLACEHOLDER, &percent.to_string()),
        ),
        Value::Array(values) => Value::Array(
            values
                .iter()
                .map(|value| substitute_rollout(value, model, percent))
                .collect(),
        ),
        Value::Object(values) => Value::Object(
            values
                .iter()
                .map(|(key, value)| (key.clone(), substitute_rollout(value, model, percent)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn validate_config(config: &EasDistributorConfig) -> Result<(), AliyunError> {
    if config.region_id.trim().is_empty()
        || config.service_name.trim().is_empty()
        || config.initial_active_version <= 0
    {
        return Err(AliyunError::InvalidConfig(
            "EAS region, service name, and initial active version are required".into(),
        ));
    }
    if !config.service_name.starts_with(PROJECT_RESOURCE_PREFIX) {
        return Err(AliyunError::InvalidConfig(
            "EAS service name must be dedicated to Supernova and start with supernova-".into(),
        ));
    }
    if config.model_versions.values().any(|version| *version <= 0) {
        return Err(AliyunError::InvalidConfig(
            "all mapped EAS versions must be positive".into(),
        ));
    }
    if let Some(model) = config.initial_active_model.as_deref()
        && config.model_versions.get(model) != Some(&config.initial_active_version)
    {
        return Err(AliyunError::InvalidConfig(
            "initial active model does not match the initial EAS version".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{TestResponse, TestServer};

    fn credentials() -> AliyunCredentials {
        AliyunCredentials::from_static("test-key", "test-secret", None).unwrap()
    }

    fn config(endpoint: String) -> EasDistributorConfig {
        let mut config = EasDistributorConfig {
            endpoint,
            region_id: DEFAULT_REGION_ID.into(),
            service_name: "supernova-inference".into(),
            initial_active_version: 1,
            initial_active_model: Some("model-a".into()),
            model_versions: BTreeMap::new(),
            rollout_body_template: Some(
                RolloutBodyTemplate::new(json!({
                    "Canary": {
                        "ModelVersion": "${MODEL_VERSION}",
                        "Percent": "${PERCENT}"
                    }
                }))
                .unwrap(),
            ),
        };
        config.map_model("model-a", 1);
        config.map_model("model-b", 2);
        config
    }

    #[test]
    fn canary_promote_and_rollback_write_versioned_plan() {
        let server = TestServer::start(|_| TestResponse::json(200, json!({"RequestId": "r"})));
        let mut distributor =
            AliyunEasModelDistributor::new(credentials(), config(server.base_url.clone())).unwrap();
        let model_b = ModelVersion::new("model-b").unwrap();
        distributor.set_canary(&model_b, 25).unwrap();
        distributor.promote(&model_b).unwrap();
        distributor.rollback(&model_b).unwrap();
        let requests = server.requests();
        assert_eq!(requests.len(), 6);
        assert_eq!(
            requests[0].headers.get("x-acs-action").map(String::as_str),
            Some("UpdateServiceLabel")
        );
        assert_eq!(
            requests[1].headers.get("x-acs-action").map(String::as_str),
            Some("CreateServiceRollout")
        );
        let canary_label: Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(canary_label["Labels"][CANARY_PERCENT_LABEL], "25");
        let rollout: Value = serde_json::from_slice(&requests[1].body).unwrap();
        assert_eq!(rollout["Canary"]["ModelVersion"], "model-b");
        assert_eq!(rollout["Canary"]["Percent"], "25");
        assert_eq!(
            requests[2].headers.get("x-acs-action").map(String::as_str),
            Some("CreateServiceRollout")
        );
        let promote_body: Value = serde_json::from_slice(&requests[2].body).unwrap();
        assert_eq!(promote_body["Canary"]["Percent"], "100");
        assert_eq!(
            requests[3].headers.get("x-acs-action").map(String::as_str),
            Some("UpdateServiceLabel")
        );
        assert_eq!(
            requests[4].headers.get("x-acs-action").map(String::as_str),
            Some("UpdateServiceVersion")
        );
        let rollback_body: Value = serde_json::from_slice(&requests[4].body).unwrap();
        assert_eq!(rollback_body["Version"], 1);
    }

    #[test]
    fn rejects_invalid_percent_unmapped_model_and_bad_template_before_writes() {
        let server = TestServer::start(|_| TestResponse::json(200, json!({})));
        let mut distributor =
            AliyunEasModelDistributor::new(credentials(), config(server.base_url.clone())).unwrap();
        let model = ModelVersion::new("model-b").unwrap();
        assert!(distributor.set_canary(&model, 0).is_err());
        assert!(distributor.set_canary(&model, 100).is_err());
        assert!(
            distributor
                .set_canary(&ModelVersion::new("missing").unwrap(), 10)
                .is_err()
        );
        assert!(server.requests().is_empty());

        assert!(RolloutBodyTemplate::new(json!({"Canary": {"Model": "static"}})).is_err());
        assert!(server.requests().is_empty());

        let mut mismatched = config(server.base_url.clone());
        mismatched.initial_active_version = 2;
        mismatched.initial_active_model = Some("model-a".into());
        assert!(AliyunEasModelDistributor::new(credentials(), mismatched).is_err());

        let mut foreign_service = config(server.base_url.clone());
        foreign_service.service_name = "gantt-relay".into();
        assert!(AliyunEasModelDistributor::new(credentials(), foreign_service).is_err());

        let mut same_version = config(server.base_url.clone());
        same_version.map_model("model-same", 1);
        let mut distributor = AliyunEasModelDistributor::new(credentials(), same_version).unwrap();
        assert!(
            distributor
                .promote(&ModelVersion::new("model-same").unwrap())
                .is_err()
        );
        assert!(server.requests().is_empty());
    }

    #[test]
    fn canary_rollback_deletes_rollout_without_rollback_version_api() {
        let server = TestServer::start(|_| TestResponse::json(200, json!({})));
        let mut distributor =
            AliyunEasModelDistributor::new(credentials(), config(server.base_url.clone())).unwrap();
        let model_b = ModelVersion::new("model-b").unwrap();
        distributor.set_canary(&model_b, 20).unwrap();
        distributor.rollback(&model_b).unwrap();
        let requests = server.requests();
        assert_eq!(requests.len(), 4);
        assert_eq!(
            requests[2].headers.get("x-acs-action").map(String::as_str),
            Some("DeleteServiceRollout")
        );
        assert_eq!(requests[2].method, "DELETE");
        assert_eq!(
            requests[3].headers.get("x-acs-action").map(String::as_str),
            Some("UpdateServiceLabel")
        );
    }

    #[test]
    fn observes_typed_rollout_completion_and_progress() {
        let server = TestServer::start(|_| {
            TestResponse::json(
                200,
                json!({
                    "RequestId": "r",
                    "Rollout": {
                        "Status": {
                            "Phase": "Completed",
                            "CurrentRevision": 1,
                            "UpdateRevision": 2,
                            "UpdatedReplicas": 2,
                            "TotalReplicas": 2
                        }
                    }
                }),
            )
        });
        let distributor =
            AliyunEasModelDistributor::new(credentials(), config(server.base_url.clone())).unwrap();
        let observation = distributor.observe_rollout().unwrap();
        assert_eq!(observation.phase, EasRolloutPhase::Completed);
        assert!(observation.is_healthy_completed());
        assert!(observation.is_terminal());
        assert_eq!(observation.current_revision, Some(1));
        assert_eq!(observation.update_revision, Some(2));
        assert_eq!(observation.updated_replicas, Some(2));
        assert_eq!(observation.total_replicas, Some(2));

        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "GET");
        assert_eq!(
            requests[0].target,
            "/api/v2/services/cn-shanghai/supernova-inference/rollout"
        );
        assert_eq!(
            requests[0].headers.get("x-acs-action").map(String::as_str),
            Some("DescribeServiceRollout")
        );
    }

    #[test]
    fn rollout_observation_fails_closed_on_unknown_or_invalid_status() {
        for (phase, expected) in [
            ("Pending", EasRolloutPhase::Pending),
            ("Running", EasRolloutPhase::Running),
            ("Paused", EasRolloutPhase::Paused),
            ("Failed", EasRolloutPhase::Failed),
        ] {
            let observation = parse_rollout_observation(&json!({
                "Rollout": {"Status": {"Phase": phase}}
            }))
            .unwrap();
            assert_eq!(observation.phase, expected);
            assert!(!observation.is_healthy_completed());
        }
        assert!(
            parse_rollout_observation(&json!({
                "Rollout": {"Status": {"Phase": "Mystery"}}
            }))
            .is_err()
        );
        assert!(
            parse_rollout_observation(&json!({
                "Rollout": {"Status": {"Phase": "Running", "UpdatedReplicas": -1}}
            }))
            .is_err()
        );
        assert!(parse_rollout_observation(&json!({"Rollout": {}})).is_err());
    }

    #[test]
    fn reconcile_failed_canary_rolls_back_rollout_and_labels() {
        let server = TestServer::start(|request| {
            match request.headers.get("x-acs-action").map(String::as_str) {
                Some("DescribeServiceRollout") => {
                    TestResponse::json(200, json!({"Rollout": {"Status": {"Phase": "Failed"}}}))
                }
                Some("DeleteServiceRollout") | Some("UpdateServiceLabel") => {
                    TestResponse::json(200, json!({}))
                }
                _ => TestResponse::status(500),
            }
        });
        let mut distributor =
            AliyunEasModelDistributor::new(credentials(), config(server.base_url.clone())).unwrap();
        distributor
            .restore_rollout_state(EasRolloutState {
                active_version: 1,
                active_model: Some("model-a".into()),
                previous_active_version: None,
                previous_active_model: None,
                canary_model: Some("model-b".into()),
                canary_percent: Some(20),
            })
            .unwrap();

        let observation = distributor.reconcile_rollout().unwrap();
        assert_eq!(observation.phase, EasRolloutPhase::Failed);
        assert_eq!(distributor.rollout_state().canary_model, None);
        assert_eq!(distributor.rollout_state().canary_percent, None);
        assert_eq!(
            server
                .requests()
                .iter()
                .filter_map(|request| request.headers.get("x-acs-action").map(String::as_str))
                .collect::<Vec<_>>(),
            vec![
                "DescribeServiceRollout",
                "DeleteServiceRollout",
                "UpdateServiceLabel"
            ]
        );
    }

    #[test]
    fn reconcile_failed_active_restores_previous_smaller_version() {
        let server = TestServer::start(|request| {
            match request.headers.get("x-acs-action").map(String::as_str) {
                Some("DescribeServiceRollout") => {
                    TestResponse::json(200, json!({"Rollout": {"Status": {"Phase": "Failed"}}}))
                }
                Some("UpdateServiceVersion") | Some("UpdateServiceLabel") => {
                    TestResponse::json(200, json!({}))
                }
                _ => TestResponse::status(500),
            }
        });
        let mut distributor =
            AliyunEasModelDistributor::new(credentials(), config(server.base_url.clone())).unwrap();
        distributor
            .restore_rollout_state(EasRolloutState {
                active_version: 2,
                active_model: Some("model-b".into()),
                previous_active_version: Some(1),
                previous_active_model: Some("model-a".into()),
                canary_model: None,
                canary_percent: None,
            })
            .unwrap();

        let observation = distributor.reconcile_rollout().unwrap();
        assert_eq!(observation.phase, EasRolloutPhase::Failed);
        assert_eq!(distributor.rollout_state().active_version, 1);
        assert_eq!(
            distributor.rollout_state().active_model.as_deref(),
            Some("model-a")
        );
        assert_eq!(distributor.rollout_state().previous_active_version, None);
        assert_eq!(
            server
                .requests()
                .iter()
                .filter_map(|request| request.headers.get("x-acs-action").map(String::as_str))
                .collect::<Vec<_>>(),
            vec![
                "DescribeServiceRollout",
                "UpdateServiceVersion",
                "UpdateServiceLabel"
            ]
        );
    }

    #[test]
    fn reconcile_non_failed_rollout_does_not_mutate_or_write() {
        for phase in ["Pending", "Running", "Paused", "Completed"] {
            let server = TestServer::start(move |_| {
                TestResponse::json(200, json!({"Rollout": {"Status": {"Phase": phase}}}))
            });
            let mut distributor =
                AliyunEasModelDistributor::new(credentials(), config(server.base_url.clone()))
                    .unwrap();
            let before = distributor.rollout_state();
            let observation = distributor.reconcile_rollout().unwrap();
            assert_eq!(distributor.rollout_state(), before);
            assert!(!observation.is_terminal() || phase == "Completed");
            let requests = server.requests();
            assert_eq!(requests.len(), 1);
            assert_eq!(
                requests[0].headers.get("x-acs-action").map(String::as_str),
                Some("DescribeServiceRollout")
            );
        }
    }

    #[test]
    fn reconcile_rollout_surfaces_compensation_failure_without_local_mutation() {
        let server = TestServer::start(|request| {
            match request.headers.get("x-acs-action").map(String::as_str) {
                Some("DescribeServiceRollout") => {
                    TestResponse::json(200, json!({"Rollout": {"Status": {"Phase": "Failed"}}}))
                }
                Some("DeleteServiceRollout") => TestResponse::json(
                    500,
                    json!({"Code": "InternalError", "Message": "rollout delete failed"}),
                ),
                _ => TestResponse::status(500),
            }
        });
        let mut distributor =
            AliyunEasModelDistributor::new(credentials(), config(server.base_url.clone())).unwrap();
        distributor
            .restore_rollout_state(EasRolloutState {
                active_version: 1,
                active_model: Some("model-a".into()),
                previous_active_version: None,
                previous_active_model: None,
                canary_model: Some("model-b".into()),
                canary_percent: Some(20),
            })
            .unwrap();

        let error = distributor.reconcile_rollout().unwrap_err().to_string();
        assert!(error.contains("automatic EAS rollback failed"));
        assert!(error.contains("rollout delete failed"));
        let state = distributor.rollout_state();
        assert_eq!(state.canary_model.as_deref(), Some("model-b"));
        assert_eq!(state.canary_percent, Some(20));
    }

    #[test]
    fn compensation_failure_is_reported() {
        let server = TestServer::start(|request| {
            match request.headers.get("x-acs-action").map(String::as_str) {
                Some("CreateServiceRollout") => TestResponse::json(200, json!({})),
                Some("UpdateServiceLabel") => TestResponse::json(
                    500,
                    json!({"Code": "InternalError", "Message": "label update failed"}),
                ),
                Some("UpdateServiceVersion") => TestResponse::json(
                    500,
                    json!({"Code": "InternalError", "Message": "compensation failed"}),
                ),
                _ => TestResponse::status(500),
            }
        });
        let mut distributor =
            AliyunEasModelDistributor::new(credentials(), config(server.base_url.clone())).unwrap();
        let error = distributor
            .promote(&ModelVersion::new("model-b").unwrap())
            .unwrap_err();
        assert!(error.contains("label update failed"));
        assert!(error.contains("remove rollout failed"));
        assert!(error.contains("restore EAS version failed"));
    }

    #[test]
    fn rollout_state_can_be_restored() {
        let server = TestServer::start(|_| TestResponse::status(500));
        let mut distributor =
            AliyunEasModelDistributor::new(credentials(), config(server.base_url.clone())).unwrap();
        distributor
            .restore_rollout_state(EasRolloutState {
                active_version: 2,
                active_model: Some("model-b".into()),
                previous_active_version: Some(1),
                previous_active_model: Some("model-a".into()),
                canary_model: None,
                canary_percent: None,
            })
            .unwrap();
        let state = distributor.rollout_state();
        assert_eq!(state.active_version, 2);
        assert_eq!(state.previous_active_version, Some(1));

        for invalid in [
            EasRolloutState {
                active_version: 2,
                active_model: Some("model-a".into()),
                previous_active_version: None,
                previous_active_model: None,
                canary_model: None,
                canary_percent: None,
            },
            EasRolloutState {
                active_version: 1,
                active_model: Some("model-a".into()),
                previous_active_version: Some(2),
                previous_active_model: None,
                canary_model: None,
                canary_percent: None,
            },
            EasRolloutState {
                active_version: 1,
                active_model: Some("model-a".into()),
                previous_active_version: None,
                previous_active_model: None,
                canary_model: Some("missing".into()),
                canary_percent: Some(10),
            },
            EasRolloutState {
                active_version: 2,
                active_model: Some("model-b".into()),
                previous_active_version: Some(2),
                previous_active_model: Some("model-b".into()),
                canary_model: None,
                canary_percent: None,
            },
        ] {
            assert!(distributor.restore_rollout_state(invalid).is_err());
        }
    }
}
