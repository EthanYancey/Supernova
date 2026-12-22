use serde_json::Value;

use crate::client::Acs3Client;
use crate::{AliyunCredentials, AliyunError, DEFAULT_REGION_ID};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ActionTrailEventQuery {
    pub resource_name: Option<String>,
    pub service_name: Option<String>,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
    pub direction: Option<String>,
    pub max_results: Option<u32>,
    pub next_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActionTrailEventPage {
    pub events: Vec<Value>,
    pub next_token: Option<String>,
}

pub struct AliyunActionTrailClient {
    client: Acs3Client,
}

impl AliyunActionTrailClient {
    pub fn aliyun(credentials: AliyunCredentials) -> Result<Self, AliyunError> {
        Self::new(
            credentials,
            &format!("https://actiontrail.{DEFAULT_REGION_ID}.aliyuncs.com"),
        )
    }

    pub fn new(credentials: AliyunCredentials, endpoint: &str) -> Result<Self, AliyunError> {
        Ok(Self {
            client: Acs3Client::new(endpoint, credentials)?,
        })
    }

    pub fn lookup_events(
        &self,
        query: &ActionTrailEventQuery,
    ) -> Result<ActionTrailEventPage, AliyunError> {
        let mut parameters = Vec::new();
        let resource_name = non_empty(query.resource_name.as_deref());
        let service_name = non_empty(query.service_name.as_deref());
        if resource_name.is_some() && service_name.is_some() {
            return Err(AliyunError::InvalidConfig(
                "ActionTrail accepts only one lookup condition".into(),
            ));
        }
        if let Some((key, value)) = resource_name
            .map(|value| ("ResourceName", value))
            .or_else(|| service_name.map(|value| ("ServiceName", value)))
        {
            parameters.push(("LookupAttribute.1.Key".into(), key.into()));
            parameters.push(("LookupAttribute.1.Value".into(), value.into()));
        }
        push_optional(&mut parameters, "StartTime", query.start_time.as_deref());
        push_optional(&mut parameters, "EndTime", query.end_time.as_deref());
        if let Some(direction) = non_empty(query.direction.as_deref()) {
            if !matches!(direction, "FORWARD" | "BACKWARD") {
                return Err(AliyunError::InvalidConfig(
                    "ActionTrail direction must be FORWARD or BACKWARD".into(),
                ));
            }
            parameters.push(("Direction".into(), direction.into()));
        }
        push_optional(&mut parameters, "NextToken", query.next_token.as_deref());
        if let Some(max_results) = query.max_results {
            if !(1..=50).contains(&max_results) {
                return Err(AliyunError::InvalidConfig(
                    "ActionTrail max_results must be between 1 and 50".into(),
                ));
            }
            parameters.push(("MaxResults".into(), max_results.to_string()));
        }
        let response =
            self.client
                .request("POST", "/", "LookupEvents", "2020-07-06", &parameters, None)?;
        let events = response
            .get("Events")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let next_token = response
            .get("NextToken")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string);
        Ok(ActionTrailEventPage { events, next_token })
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.trim().is_empty())
}

fn push_optional(parameters: &mut Vec<(String, String)>, key: &str, value: Option<&str>) {
    if let Some(value) = non_empty(value) {
        parameters.push((key.into(), value.into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{TestResponse, TestServer};
    use serde_json::json;

    fn credentials() -> AliyunCredentials {
        AliyunCredentials::from_static("test-key", "test-secret", None).unwrap()
    }

    #[test]
    fn lookup_events_uses_rpc_action_and_returns_page() {
        let server = TestServer::start(|_| {
            TestResponse::json(
                200,
                json!({
                    "Events": [{"EventName": "DeleteObject", "ServiceName": "Oss"}],
                    "NextToken": "next-1"
                }),
            )
        });
        let client = AliyunActionTrailClient::new(credentials(), &server.base_url).unwrap();
        let page = client
            .lookup_events(&ActionTrailEventQuery {
                resource_name: Some("supernova/training/backup/pkg-1.json".into()),
                start_time: Some("2026-12-21T00:00:00Z".into()),
                end_time: Some("2026-12-22T00:00:00Z".into()),
                max_results: Some(10),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page.events.len(), 1);
        assert_eq!(page.next_token.as_deref(), Some("next-1"));
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].headers.get("x-acs-action").map(String::as_str),
            Some("LookupEvents")
        );
        assert_eq!(
            requests[0].headers.get("x-acs-version").map(String::as_str),
            Some("2020-07-06")
        );
        assert!(
            requests[0]
                .target
                .contains("LookupAttribute.1.Key=ResourceName")
        );
        assert!(requests[0].target.contains("LookupAttribute.1.Value="));
        assert!(requests[0].target.contains("MaxResults=10"));
    }

    #[test]
    fn rejects_zero_page_size_locally() {
        let server = TestServer::start(|_| TestResponse::json(200, json!({})));
        let client = AliyunActionTrailClient::new(credentials(), &server.base_url).unwrap();
        assert!(
            client
                .lookup_events(&ActionTrailEventQuery {
                    max_results: Some(0),
                    ..Default::default()
                })
                .is_err()
        );
        assert!(server.requests().is_empty());
    }

    #[test]
    fn rejects_multiple_lookup_conditions_and_invalid_direction() {
        let server = TestServer::start(|_| TestResponse::json(200, json!({})));
        let client = AliyunActionTrailClient::new(credentials(), &server.base_url).unwrap();
        assert!(
            client
                .lookup_events(&ActionTrailEventQuery {
                    resource_name: Some("bucket/object".into()),
                    service_name: Some("Oss".into()),
                    ..Default::default()
                })
                .is_err()
        );
        assert!(
            client
                .lookup_events(&ActionTrailEventQuery {
                    direction: Some("SIDEWAYS".into()),
                    ..Default::default()
                })
                .is_err()
        );
        assert!(server.requests().is_empty());
    }
}
