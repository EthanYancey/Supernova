# Operations

## Production surfaces

Supernova includes Aliyun model-operations adapters, OSS package storage, KMS,
and training/inference service boundaries. The desktop capture and project
store remain local-first.

## Secrets

- Production credentials come only from runtime-managed environment variables,
  workload identity, or STS. Do not place production tokens in local `.env`
  files or source control.
- `AliyunCredentials::from_env` is the only public credential entry point and
  must reject root or unknown principals.
- Logs, diagnostics, and reports must redact access keys, secret keys, security
  tokens, and provider payloads.

## Backup and restore

- A production backup must use a failure domain independent from the source
  data: separate physical disk or independent cloud failure domain with
  isolated credentials.
- No completed restore drill is recorded in this repository at migration time.
  Treat backups as unverified until a restore drill and its evidence are added
  here.

## Production-change gate

Before any production write, publish, upload, migration, or state-changing
test, obtain explicit approval for the exact target, payload, and cleanup
plan. Verify cleanup from authoritative storage and derived caches.
