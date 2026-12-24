import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  MANIFEST_SCHEMA,
  compareSemver,
  generateSigningKeyPair,
  hashFile,
  loadReleaseState,
  rollbackRelease,
  signReleaseManifest,
  stageRelease,
  verifyReleaseManifest,
} from './release_update.mjs';

const scriptPath = fileURLToPath(new URL('./release_update.mjs', import.meta.url));
const temp = mkdtempSync(path.join(os.tmpdir(), 'supernova-release-test-'));
let assertions = 0;
const check = (condition, message) => {
  assertions += 1;
  assert.ok(condition, message);
};
const rejects = async (operation, expected, message) => {
  assertions += 1;
  await assert.rejects(operation, error => {
    assert.match(error.message, expected);
    return true;
  }, message);
};
const write = (name, contents) => {
  const filePath = path.join(temp, name);
  mkdirSync(path.dirname(filePath), { recursive: true });
  writeFileSync(filePath, contents);
  return filePath;
};
const signedManifest = async ({ privateKeyPem, artifactPath, version, channel = 'internal', target = 'macos-arm64', publishedAtMs = 1000, notes }) => {
  const artifact = { fileName: path.basename(artifactPath), ...(await hashFile(artifactPath)) };
  return signReleaseManifest({ privateKeyPem, channel, target, version, publishedAtMs, artifact, ...(notes === undefined ? {} : { notes }) });
};

try {
  check(compareSemver('0.1.0-alpha.2', '0.1.0-alpha.10') === -1, 'numeric prerelease identifiers must compare numerically');
  check(compareSemver('0.1.0-alpha.10', '0.1.0-beta.1') === -1, 'alphabetic prerelease must sort lexically');
  check(compareSemver('0.1.0-beta.1', '0.1.0') === -1, 'prerelease must sort before final release');
  check(compareSemver('1.2.3+build.1', '1.2.3+build.2') === 0, 'build metadata must not affect precedence');
  assertions += 1;
  assert.throws(() => compareSemver('01.2.3', '1.2.3'), /invalid semantic version/);

  const keys = generateSigningKeyPair();
  const artifactPath = write('artifacts/Supernova-0.1.0-alpha.2.zip', 'release-alpha-2');
  const manifest = await signedManifest({ privateKeyPem: keys.privateKeyPem, artifactPath, version: '0.1.0-alpha.2', notes: 'internal drill' });
  const verified = await verifyReleaseManifest(manifest, keys.publicKeyPem, artifactPath);
  check(verified.verified !== false && verified.payload.version === '0.1.0-alpha.2', 'signed manifest must verify with matching key and artifact');
  check(!('signature' in verified.payload), 'verified payload must exclude signature');
  check(verified.keyId === manifest.signature.keyId, 'verified signature must report the matching key id');
  check(manifest.schemaVersion === MANIFEST_SCHEMA && manifest.signature.algorithm === 'ed25519', 'manifest must bind schema and Ed25519 algorithm');
  const changedVersion = { ...manifest, version: '0.1.0-alpha.3' };
  await rejects(() => verifyReleaseManifest(changedVersion, keys.publicKeyPem, artifactPath), /signature is invalid/, 'modified signed fields must fail verification');
  const alteredArtifact = write('artifacts/tampered.zip', Buffer.from('release-alpha-2', 'utf8').fill('X', 0, 1));
  await rejects(() => verifyReleaseManifest(manifest, keys.publicKeyPem, alteredArtifact), /artifact sha256 mismatch/, 'same-size artifact tampering must fail checksum verification');
  const wrongKeys = generateSigningKeyPair();
  await rejects(() => verifyReleaseManifest(manifest, wrongKeys.publicKeyPem, artifactPath), /keyId does not match/, 'wrong public key must be rejected');
  const extraField = { ...manifest, channelOverride: 'stable' };
  await rejects(() => verifyReleaseManifest(extraField, keys.publicKeyPem, artifactPath), /unexpected field: channelOverride/, 'unknown signed manifest fields must be rejected');

  const stateDir = path.join(temp, 'state');
  const privateKeyPath = write('keys/release-private.pem', keys.privateKeyPem);
  const publicKeyPath = write('keys/release-public.pem', keys.publicKeyPem);
  const v1Artifact = write('artifacts/Supernova-v1.zip', 'signed-release-v1');
  const v2Artifact = write('artifacts/Supernova-v2.zip', 'signed-release-v2');
  const v1Manifest = await signedManifest({ privateKeyPem: keys.privateKeyPem, artifactPath: v1Artifact, version: '0.1.0-alpha.2', publishedAtMs: 1000 });
  const v2Manifest = await signedManifest({ privateKeyPem: keys.privateKeyPem, artifactPath: v2Artifact, version: '0.1.0-alpha.3', publishedAtMs: 2000 });
  const v1ManifestPath = write('manifests/v1.json', JSON.stringify(v1Manifest));
  const v2ManifestPath = write('manifests/v2.json', JSON.stringify(v2Manifest));

  await rejects(() => rollbackRelease(path.join(temp, 'empty-state')), /no active release/, 'rollback without staged release must fail');
  const stagedV1 = await stageRelease(stateDir, { manifestPath: v1ManifestPath, publicKeyPath, artifactPath: v1Artifact, atMs: 10 });
  check(stagedV1.state.active.version === '0.1.0-alpha.2' && stagedV1.state.previous === null, 'first stage must become active without previous');
  check(stagedV1.state.history.length === 1 && stagedV1.state.history[0].action === 'stage', 'stage must append audit history');
  check(existsSync(stagedV1.artifactPath), 'staged artifact must be copied into release store');
  await rejects(() => stageRelease(stateDir, { manifestPath: v1ManifestPath, publicKeyPath, artifactPath: v1Artifact, atMs: 11 }), /version must increase/, 'same version cannot be staged twice');
  const mismatched = await signedManifest({ privateKeyPem: keys.privateKeyPem, artifactPath: v2Artifact, version: '0.1.0-alpha.4', channel: 'beta', publishedAtMs: 2500 });
  const mismatchedPath = write('manifests/beta.json', JSON.stringify(mismatched));
  await rejects(() => stageRelease(stateDir, { manifestPath: mismatchedPath, publicKeyPath, artifactPath: v2Artifact }), /channel or target does not match/, 'channel mismatch must be rejected');

  const stagedV2 = await stageRelease(stateDir, { manifestPath: v2ManifestPath, publicKeyPath, artifactPath: v2Artifact, atMs: 20 });
  check(stagedV2.state.active.version === '0.1.0-alpha.3' && stagedV2.state.previous.version === '0.1.0-alpha.2', 'second stage must keep prior active as previous');
  check(stagedV2.state.history.length === 2, 'second stage must preserve prior history');
  const storedV2 = stagedV2.artifactPath;
  writeFileSync(storedV2, 'corrupted-after-stage');
  const rolledBack = await rollbackRelease(stateDir, { atMs: 30 });
  check(rolledBack.state.active.version === '0.1.0-alpha.2' && rolledBack.state.previous.version === '0.1.0-alpha.3', 'rollback must swap active and previous');
  check(rolledBack.state.history.at(-1).action === 'rollback' && rolledBack.state.history.at(-1).atMs === 30, 'rollback must append audit history');
  check((await hashFile(rolledBack.artifactPath)).sha256 === v1Manifest.artifact.sha256, 'rollback must activate the verified previous artifact');
  const v3Manifest = await signedManifest({ privateKeyPem: keys.privateKeyPem, artifactPath: v2Artifact, version: '0.1.0-alpha.4', publishedAtMs: 3000 });
  const v3ManifestPath = write('manifests/v3.json', JSON.stringify(v3Manifest));
  writeFileSync(rolledBack.artifactPath, 'corrupt-current');
  await rejects(() => stageRelease(stateDir, { manifestPath: v3ManifestPath, publicKeyPath, artifactPath: v2Artifact }), /stored release artifact is corrupt/, 'stage must reject a corrupt active artifact');
  check(loadReleaseState(stateDir).active.version === '0.1.0-alpha.2', 'failed stage must retain active state');

  const guardedState = path.join(temp, 'guarded-state');
  const guardedV1 = await stageRelease(guardedState, { manifestPath: v1ManifestPath, publicKeyPath, artifactPath: v1Artifact, atMs: 40 });
  await stageRelease(guardedState, { manifestPath: v2ManifestPath, publicKeyPath, artifactPath: v2Artifact, atMs: 50 });
  writeFileSync(guardedV1.artifactPath, 'corrupt-previous');
  await rejects(() => rollbackRelease(guardedState, { atMs: 60 }), /stored release artifact is corrupt/, 'rollback must reject corrupt previous artifact');
  const guardedAfter = loadReleaseState(guardedState);
  check(guardedAfter.active.version === '0.1.0-alpha.3' && guardedAfter.history.length === 2, 'failed rollback must leave active state unchanged');

  const cliDir = path.join(temp, 'cli');
  const runCli = args => {
    const result = spawnSync(process.execPath, [scriptPath, ...args], { encoding: 'utf8' });
    if (result.status !== 0) throw new Error(`${result.stderr}${result.stdout}`);
    return JSON.parse(result.stdout);
  };
  const generated = runCli(['keygen', '--private-key', path.join(cliDir, 'private.pem'), '--public-key', path.join(cliDir, 'public.pem')]);
  check(generated.privateKey.endsWith('private.pem') && existsSync(generated.publicKey), 'CLI keygen must write both key files');
  const duplicateKeygen = spawnSync(process.execPath, [scriptPath, 'keygen', '--private-key', generated.privateKey, '--public-key', generated.publicKey], { encoding: 'utf8' });
  check(duplicateKeygen.status !== 0 && duplicateKeygen.stderr.includes('refusing to overwrite'), 'CLI keygen must refuse overwriting existing keys');
  const cliArtifact = write('cli/Supernova-cli-v1.zip', 'cli-v1');
  const signed = runCli(['sign', '--artifact', cliArtifact, '--private-key', generated.privateKey, '--version', '1.0.0-alpha.1', '--channel', 'stable', '--target', 'windows-x86_64', '--published-at-ms', '100', '--out', path.join(cliDir, 'v1.json')]);
  check(signed.manifest.endsWith('.json') && signed.artifact.size === 6, 'CLI sign must hash artifact and write manifest');
  const cliPublic = generated.publicKey;
  const verifiedCli = runCli(['verify', '--manifest', signed.manifest, '--public-key', cliPublic, '--artifact', cliArtifact]);
  check(verifiedCli.verified === true && verifiedCli.payload.version === '1.0.0-alpha.1', 'CLI verify must validate signed artifact');
  const cliState = path.join(cliDir, 'state');
  const firstStage = runCli(['stage', '--state-dir', cliState, '--manifest', signed.manifest, '--public-key', cliPublic, '--artifact', cliArtifact, '--at-ms', '110']);
  check(firstStage.state.active.version === '1.0.0-alpha.1', 'CLI stage must persist first release');
  const cliArtifactV2 = write('cli/Supernova-cli-v2.zip', 'cli-v2');
  const signedV2 = runCli(['sign', '--artifact', cliArtifactV2, '--private-key', generated.privateKey, '--version', '1.0.0-alpha.2', '--channel', 'stable', '--target', 'windows-x86_64', '--published-at-ms', '200', '--out', path.join(cliDir, 'v2.json')]);
  runCli(['stage', '--state-dir', cliState, '--manifest', signedV2.manifest, '--public-key', cliPublic, '--artifact', cliArtifactV2, '--at-ms', '210']);
  const cliRollback = runCli(['rollback', '--state-dir', cliState, '--at-ms', '220']);
  check(cliRollback.state.active.version === '1.0.0-alpha.1', 'CLI rollback must restore prior release');
  const cliStatus = runCli(['status', '--state-dir', cliState]);
  check(cliStatus.state.active.version === '1.0.0-alpha.1' && existsSync(cliStatus.artifactPath), 'CLI status must verify and locate active artifact');
  const unsupported = spawnSync(process.execPath, [scriptPath, 'status', '--state-dir', cliState, '--unexpected', 'x'], { encoding: 'utf8' });
  check(unsupported.status !== 0 && unsupported.stderr.includes('unsupported option'), 'CLI must reject unsupported options');

  console.log(`release update integrity tests passed: ${assertions} assertions`);
} finally {
  rmSync(temp, { recursive: true, force: true });
}
