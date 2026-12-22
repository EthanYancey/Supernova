use std::collections::BTreeMap;

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;

const ACS3_ALGORITHM: &str = "ACS3-HMAC-SHA256";
const OSS4_ALGORITHM: &str = "OSS4-HMAC-SHA256";

pub(crate) struct Acs3SigningInput<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub query: &'a [(String, String)],
    pub headers: &'a BTreeMap<String, String>,
    pub body: &'a [u8],
    pub access_key_id: &'a str,
    pub access_key_secret: &'a str,
}

pub(crate) struct OssSigningInput<'a> {
    pub method: &'a str,
    pub bucket: &'a str,
    pub key: &'a str,
    pub query: &'a [(String, String)],
    pub region_id: &'a str,
    pub headers: &'a BTreeMap<String, String>,
    pub access_key_id: &'a str,
    pub access_key_secret: &'a str,
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub(crate) fn encode_segment(value: &str) -> String {
    percent_encode(value, false)
}

pub(crate) fn encode_path(path: &str) -> String {
    percent_encode(path, true)
}

pub(crate) fn canonical_query(query: &[(String, String)]) -> String {
    let mut encoded = query
        .iter()
        .map(|(key, value)| (encode_segment(key), encode_segment(value)))
        .collect::<Vec<_>>();
    encoded.sort();
    encoded
        .into_iter()
        .map(|(key, value)| {
            if value.is_empty() {
                key
            } else {
                format!("{key}={value}")
            }
        })
        .collect::<Vec<_>>()
        .join("&")
}

pub(crate) fn acs3_authorization(input: &Acs3SigningInput<'_>) -> String {
    let canonical_uri = encode_path(if input.path.is_empty() {
        "/"
    } else {
        input.path
    });
    let canonical_query = canonical_query(input.query);
    let canonical_headers = canonical_headers(input.headers);
    let signed_headers = input
        .headers
        .keys()
        .map(|key| key.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(";");
    let payload_hash = sha256_hex(input.body);
    let canonical_request = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        input.method,
        canonical_uri,
        canonical_query,
        canonical_headers,
        signed_headers,
        payload_hash
    );
    let string_to_sign = format!(
        "{}\n{}",
        ACS3_ALGORITHM,
        sha256_hex(canonical_request.as_bytes())
    );
    let signature = hmac_sha256_hex(
        input.access_key_secret.as_bytes(),
        string_to_sign.as_bytes(),
    );
    format!(
        "{ACS3_ALGORITHM} Credential={},SignedHeaders={},Signature={}",
        input.access_key_id, signed_headers, signature
    )
}

pub(crate) fn oss4_authorization(input: &OssSigningInput<'_>) -> String {
    let canonical_uri = format!(
        "/{}/{}",
        encode_segment(input.bucket),
        encode_path(input.key)
    );
    let canonical_headers = oss_canonical_headers(input.headers);
    let datetime = input.headers.get("x-oss-date").cloned().unwrap_or_default();
    let date = datetime.get(..8).unwrap_or_default();
    let scope = format!("{date}/{}/oss/aliyun_v4_request", input.region_id);
    let query = canonical_query(input.query);
    let canonical_request = format!(
        "{}\n{}\n{}\n{}\n\nUNSIGNED-PAYLOAD",
        input.method, canonical_uri, query, canonical_headers
    );
    let string_to_sign = format!(
        "{OSS4_ALGORITHM}\n{datetime}\n{scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );
    let signing_key = oss_signing_key(input.access_key_secret, date, input.region_id);
    let signature = hmac_sha256_hex(&signing_key, string_to_sign.as_bytes());
    format!(
        "{OSS4_ALGORITHM} Credential={}/{scope},Signature={signature}",
        input.access_key_id
    )
}

fn canonical_headers(headers: &BTreeMap<String, String>) -> String {
    let mut headers = headers
        .iter()
        .map(|(key, value)| (key.to_ascii_lowercase(), value.trim().to_string()))
        .collect::<Vec<_>>();
    headers.sort_by(|left, right| left.0.cmp(&right.0));
    headers
        .into_iter()
        .map(|(key, value)| format!("{key}:{value}\n"))
        .collect()
}

fn oss_canonical_headers(headers: &BTreeMap<String, String>) -> String {
    let mut headers = headers
        .iter()
        .filter_map(|(key, value)| {
            let lower = key.to_ascii_lowercase();
            let signed =
                lower.starts_with("x-oss-") || lower == "content-type" || lower == "content-md5";
            signed.then(|| (lower, value.trim().to_string()))
        })
        .collect::<Vec<_>>();
    headers.sort_by(|left, right| left.0.cmp(&right.0));
    headers
        .into_iter()
        .map(|(key, value)| format!("{key}:{value}\n"))
        .collect()
}

fn oss_signing_key(secret: &str, date: &str, region_id: &str) -> Vec<u8> {
    let initial = format!("aliyun_v4{secret}");
    let date_key = hmac_sha256(initial.as_bytes(), date.as_bytes());
    let region_key = hmac_sha256(&date_key, region_id.as_bytes());
    let service_key = hmac_sha256(&region_key, b"oss");
    hmac_sha256(&service_key, b"aliyun_v4_request")
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts keys of any length");
    mac.update(message);
    mac.finalize().into_bytes().to_vec()
}

fn hmac_sha256_hex(key: &[u8], message: &[u8]) -> String {
    hex::encode(hmac_sha256(key, message))
}

fn percent_encode(value: &str, keep_slash: bool) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        let unreserved = byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'.' | b'_' | b'~')
            || (keep_slash && byte == b'/');
        if unreserved {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_is_encoded_and_sorted() {
        let query = vec![
            ("z".into(), "a b".into()),
            ("a".into(), "中".into()),
            ("empty".into(), String::new()),
        ];
        assert_eq!(canonical_query(&query), "a=%E4%B8%AD&empty&z=a%20b");
    }

    #[test]
    fn acs3_signature_is_stable() {
        let mut headers = BTreeMap::new();
        headers.insert("accept".into(), "application/json".into());
        headers.insert("host".into(), "kms.cn-shanghai.aliyuncs.com".into());
        headers.insert("x-acs-action".into(), "AsymmetricVerify".into());
        headers.insert("x-acs-content-sha256".into(), sha256_hex(b""));
        headers.insert("x-acs-date".into(), "2026-12-22T00:00:00Z".into());
        headers.insert("x-acs-signature-nonce".into(), "test-nonce".into());
        headers.insert("x-acs-version".into(), "2016-01-20".into());
        let authorization = acs3_authorization(&Acs3SigningInput {
            method: "POST",
            path: "/",
            query: &[("KeyId".into(), "key-1".into())],
            headers: &headers,
            body: b"",
            access_key_id: "test-access-key",
            access_key_secret: "test-secret",
        });
        assert_eq!(
            authorization,
            "ACS3-HMAC-SHA256 Credential=test-access-key,SignedHeaders=accept;host;x-acs-action;x-acs-content-sha256;x-acs-date;x-acs-signature-nonce;x-acs-version,Signature=fd5d453b65ce1b5aac0242bafde6317676c2b569b49b45a4eaa8b2d27ec62cbd"
        );
    }

    #[test]
    fn oss4_signature_is_stable() {
        let mut headers = BTreeMap::new();
        headers.insert("content-type".into(), "text/plain".into());
        headers.insert("x-oss-content-sha256".into(), "UNSIGNED-PAYLOAD".into());
        headers.insert("x-oss-date".into(), "20231216T000000Z".into());
        let authorization = oss4_authorization(&OssSigningInput {
            method: "PUT",
            bucket: "bucket",
            key: "folder/test.txt",
            query: &[],
            region_id: "cn-shanghai",
            headers: &headers,
            access_key_id: "test-access-key",
            access_key_secret: "test-secret",
        });
        assert_eq!(
            authorization,
            "OSS4-HMAC-SHA256 Credential=test-access-key/20231216/cn-shanghai/oss/aliyun_v4_request,Signature=fbc7df81a9fb232469e14dc3b133482aeaf061756b5b84dab9f115eac023a233"
        );
    }
}
