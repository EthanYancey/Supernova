#!/usr/bin/env node
import {
  createHash,
  createPrivateKey,
  createPublicKey,
  generateKeyPairSync,
  sign,
  verify,
} from 'node:crypto';
import {
  copyFileSync,
  createReadStream,
  existsSync,
  mkdirSync,
  readFileSync,
  renameSync,
  writeFileSync,
} from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

export const MANIFEST_SCHEMA = 'supernova.release-manifest/v1';
export const STATE_SCHEMA = 'supernova.release-state/v1';

const PRODUCT = 'Supernova';
const CHANNELS = new Set(['internal', 'beta', 'stable']);
const TARGETS = new Set(['macos-arm64', 'windows-x86_64', 'windows-arm64']);
const SHA256 = /^[0-9a-f]{64}$/;
const SEMVER = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/;

function fail(message) {
  throw new Error(message);
}

function exactKeys(value, required, optional = []) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) fail('expected object');
  const allowed = new Set([...required, ...optional]);
  for (const key of Object.keys(value)) {
    if (!allowed.has(key)) fail(`unexpected field: ${key}`);
  }
  for (const key of required) {
    if (!(key in value)) fail(`missing field: ${key}`);
  }
}

function normalizePublicKey(publicKeyPem) {
  const key = createPublicKey(publicKeyPem);
  if (key.asymmetricKeyType !== 'ed25519') fail('public key must be Ed25519');
  return key;
}

function keyIdFor(publicKey) {
  const digest = createHash('sha256').update(publicKey.export({ type: 'spki', format: 'der' })).digest('hex');
  return `sha256:${digest}`;
}

function assertVersion(version) {
  if (typeof version !== 'string' || !SEMVER.test(version)) fail(`invalid semantic version: ${version}`);
}

export function compareSemver(left, right) {
  assertVersion(left);
  assertVersion(right);
  const leftMatch = SEMVER.exec(left);
  const rightMatch = SEMVER.exec(right);
  for (let index = 1; index <= 3; index += 1) {
    const difference = Number(leftMatch[index]) - Number(rightMatch[index]);
    if (difference !== 0) return Math.sign(difference);
  }
  const leftPre = leftMatch[4]?.split('.') || [];
  const rightPre = rightMatch[4]?.split('.') || [];
  if (leftPre.length === 0 || rightPre.length === 0) {
    return leftPre.length === rightPre.length ? 0 : leftPre.length === 0 ? 1 : -1;
  }
  for (let index = 0; index < Math.max(leftPre.length, rightPre.length); index += 1) {
    const leftPart = leftPre[index];
    const rightPart = rightPre[index];
    if (leftPart === undefined) return -1;
    if (rightPart === undefined) return 1;
    if (leftPart === rightPart) continue;
    const leftNumeric = /^\d+$/.test(leftPart);
    const rightNumeric = /^\d+$/.test(rightPart);
    if (leftNumeric && rightNumeric) return Math.sign(Number(leftPart) - Number(rightPart));
    if (leftNumeric !== rightNumeric) return leftNumeric ? -1 : 1;
    return leftPart < rightPart ? -1 : 1;
  }
  return 0;
}

function unsignedPayload(manifest) {
  const payload = {
    schemaVersion: manifest.schemaVersion,
    product: manifest.product,
    channel: manifest.channel,
    target: manifest.target,
    version: manifest.version,
    publishedAtMs: manifest.publishedAtMs,
    artifact: {
      fileName: manifest.artifact.fileName,
      size: manifest.artifact.size,
      sha256: manifest.artifact.sha256,
    },
  };
  if (manifest.notes !== undefined) payload.notes = manifest.notes;
  return payload;
}

export function canonicalManifestPayload(manifest) {
  return Buffer.from(JSON.stringify(unsignedPayload(manifest)), 'utf8');
}

function validateUnsignedManifest(manifest) {
  exactKeys(manifest, ['schemaVersion', 'product', 'channel', 'target', 'version', 'publishedAtMs', 'artifact'], ['notes']);
  if (manifest.schemaVersion !== MANIFEST_SCHEMA) fail('unsupported release manifest schema');
  if (manifest.product !== PRODUCT) fail('release manifest product must be Supernova');
  if (!CHANNELS.has(manifest.channel)) fail(`unsupported release channel: ${manifest.channel}`);
  if (!TARGETS.has(manifest.target)) fail(`unsupported release target: ${manifest.target}`);
  assertVersion(manifest.version);
  if (!Number.isSafeInteger(manifest.publishedAtMs) || manifest.publishedAtMs <= 0) fail('publishedAtMs must be a positive safe integer');
  exactKeys(manifest.artifact, ['fileName', 'size', 'sha256']);
  const { fileName, size, sha256 } = manifest.artifact;
  if (typeof fileName !== 'string' || fileName.length === 0 || fileName.length > 255 || fileName.includes('/') || fileName.includes('\\') || fileName === '.' || fileName === '..') {
    fail('artifact fileName must be a plain basename');
  }
  if (!Number.isSafeInteger(size) || size <= 0) fail('artifact size must be a positive safe integer');
  if (typeof sha256 !== 'string' || !SHA256.test(sha256)) fail('artifact sha256 must be 64 lowercase hex characters');
  if (manifest.notes !== undefined && (typeof manifest.notes !== 'string' || manifest.notes.length > 10_000)) fail('notes must be a string up to 10000 characters');
}

function validateSignedManifest(manifest) {
  exactKeys(manifest, ['schemaVersion', 'product', 'channel', 'target', 'version', 'publishedAtMs', 'artifact', 'signature'], ['notes']);
  exactKeys(manifest.signature, ['algorithm', 'keyId', 'value']);
  if (manifest.signature.algorithm !== 'ed25519') fail('release signature algorithm must be Ed25519');
  if (typeof manifest.signature.keyId !== 'string' || !/^sha256:[0-9a-f]{64}$/.test(manifest.signature.keyId)) fail('invalid release signing keyId');
  if (typeof manifest.signature.value !== 'string' || manifest.signature.value.length > 256) fail('invalid release signature value');
  const unsigned = { ...manifest };
  delete unsigned.signature;
  validateUnsignedManifest(unsigned);
}

export function generateSigningKeyPair() {
  const { privateKey, publicKey } = generateKeyPairSync('ed25519');
  return {
    privateKeyPem: privateKey.export({ type: 'pkcs8', format: 'pem' }),
    publicKeyPem: publicKey.export({ type: 'spki', format: 'pem' }),
  };
}

export function signReleaseManifest({ privateKeyPem, schemaVersion = MANIFEST_SCHEMA, product = PRODUCT, channel, target, version, publishedAtMs, artifact, notes }) {
  const privateKey = createPrivateKey(privateKeyPem);
  if (privateKey.asymmetricKeyType !== 'ed25519') fail('private key must be Ed25519');
  const unsigned = { schemaVersion, product, channel, target, version, publishedAtMs, artifact, ...(notes === undefined ? {} : { notes }) };
  validateUnsignedManifest(unsigned);
  const publicKey = createPublicKey(privateKey);
  const signatureValue = sign(null, canonicalManifestPayload(unsigned), privateKey).toString('base64');
  return {
    ...unsigned,
    signature: { algorithm: 'ed25519', keyId: keyIdFor(publicKey), value: signatureValue },
  };
}

export async function hashFile(filePath) {
  return await new Promise((resolve, reject) => {
    const hash = createHash('sha256');
    let size = 0;
    const stream = createReadStream(filePath);
    stream.on('data', chunk => {
      size += chunk.length;
      hash.update(chunk);
    });
    stream.on('error', reject);
    stream.on('end', () => resolve({ size, sha256: hash.digest('hex') }));
  });
}

export async function verifyReleaseManifest(manifest, publicKeyPem, artifactPath) {
  validateSignedManifest(manifest);
  const publicKey = normalizePublicKey(publicKeyPem);
  const expectedKeyId = keyIdFor(publicKey);
  if (manifest.signature.keyId !== expectedKeyId) fail('release signing keyId does not match public key');
  const verified = verify(null, canonicalManifestPayload(manifest), publicKey, Buffer.from(manifest.signature.value, 'base64'));
  if (!verified) fail('release manifest signature is invalid');
  if (artifactPath) {
    const actual = await hashFile(artifactPath);
    if (actual.size !== manifest.artifact.size) fail(`artifact size mismatch: expected ${manifest.artifact.size}, got ${actual.size}`);
    if (actual.sha256 !== manifest.artifact.sha256) fail(`artifact sha256 mismatch: expected ${manifest.artifact.sha256}, got ${actual.sha256}`);
  }
  return { payload: unsignedPayload(manifest), keyId: expectedKeyId };
}

function statePath(stateDir) {
  return path.join(stateDir, 'state.json');
}

function validateReleaseRecord(record, label) {
  exactKeys(record, ['version', 'channel', 'target', 'sha256', 'size', 'fileName', 'artifactPath', 'publishedAtMs', 'keyId']);
  assertVersion(record.version);
  if (!CHANNELS.has(record.channel)) fail(`${label} channel is invalid`);
  if (!TARGETS.has(record.target)) fail(`${label} target is invalid`);
  if (!SHA256.test(record.sha256)) fail(`${label} sha256 is invalid`);
  if (!Number.isSafeInteger(record.size) || record.size <= 0) fail(`${label} size is invalid`);
  if (typeof record.fileName !== 'string' || record.fileName.length === 0 || record.fileName !== path.basename(record.fileName) || record.fileName.includes('\\')) fail(`${label} fileName is invalid`);
  if (typeof record.artifactPath !== 'string' || !/^releases\/[0-9a-f]{64}\/[^/\\]+$/.test(record.artifactPath)) fail(`${label} artifactPath is invalid`);
  if (!Number.isSafeInteger(record.publishedAtMs) || record.publishedAtMs <= 0) fail(`${label} publishedAtMs is invalid`);
  if (typeof record.keyId !== 'string' || !/^sha256:[0-9a-f]{64}$/.test(record.keyId)) fail(`${label} keyId is invalid`);
}

function validateHistoryEntry(entry) {
  exactKeys(entry, ['action', 'atMs', 'fromVersion', 'toVersion', 'sha256']);
  if (!['stage', 'rollback'].includes(entry.action)) fail('release history action is invalid');
  if (!Number.isSafeInteger(entry.atMs) || entry.atMs <= 0) fail('release history timestamp is invalid');
  if (entry.fromVersion !== null) assertVersion(entry.fromVersion);
  assertVersion(entry.toVersion);
  if (typeof entry.sha256 !== 'string' || !SHA256.test(entry.sha256)) fail('release history sha256 is invalid');
}

function validateState(state) {
  exactKeys(state, ['schemaVersion', 'channel', 'target', 'active', 'previous', 'history']);
  if (state.schemaVersion !== STATE_SCHEMA) fail('unsupported release state schema');
  if (!CHANNELS.has(state.channel) || !TARGETS.has(state.target)) fail('release state channel or target is invalid');
  if (state.active === null) fail('release state must contain an active release');
  validateReleaseRecord(state.active, 'active release');
  if (state.previous !== null) validateReleaseRecord(state.previous, 'previous release');
  if (state.active.channel !== state.channel || state.active.target !== state.target) fail('active release does not match state channel or target');
  if (state.previous && (state.previous.channel !== state.channel || state.previous.target !== state.target)) fail('previous release does not match state channel or target');
  if (!Array.isArray(state.history) || state.history.some(entry => !entry || typeof entry !== 'object')) fail('release state history is invalid');
  state.history.forEach(validateHistoryEntry);
}

export function loadReleaseState(stateDir) {
  const file = statePath(stateDir);
  if (!existsSync(file)) return null;
  const state = JSON.parse(readFileSync(file, 'utf8'));
  validateState(state);
  return state;
}

function writeStateAtomically(stateDir, state) {
  validateState(state);
  mkdirSync(stateDir, { recursive: true });
  const target = statePath(stateDir);
  const temporary = `${target}.tmp-${process.pid}-${Date.now()}-${Math.random().toString(16).slice(2)}`;
  writeFileSync(temporary, `${JSON.stringify(state, null, 2)}\n`, { mode: 0o600 });
  renameSync(temporary, target);
}

function releaseRecord(manifest, artifactPath, keyId) {
  return {
    version: manifest.version,
    channel: manifest.channel,
    target: manifest.target,
    sha256: manifest.artifact.sha256,
    size: manifest.artifact.size,
    fileName: manifest.artifact.fileName,
    artifactPath: artifactPath.split(path.sep).join('/'),
    publishedAtMs: manifest.publishedAtMs,
    keyId,
  };
}

async function verifyStoredArtifact(stateDir, record) {
  const storedPath = path.join(stateDir, ...record.artifactPath.split('/'));
  if (!existsSync(storedPath)) fail(`stored release artifact is missing: ${record.version}`);
  const actual = await hashFile(storedPath);
  if (actual.size !== record.size || actual.sha256 !== record.sha256) fail(`stored release artifact is corrupt: ${record.version}`);
  return storedPath;
}

export async function stageRelease(stateDir, { manifestPath, publicKeyPath, artifactPath, atMs = Date.now() }) {
  if (!Number.isSafeInteger(atMs) || atMs <= 0) fail('stage timestamp must be a positive safe integer');
  const manifest = JSON.parse(readFileSync(manifestPath, 'utf8'));
  const publicKeyPem = readFileSync(publicKeyPath, 'utf8');
  const { keyId } = await verifyReleaseManifest(manifest, publicKeyPem, artifactPath);
  const existing = loadReleaseState(stateDir);
  if (existing) {
    await verifyStoredArtifact(stateDir, existing.active);
    if (existing.channel !== manifest.channel || existing.target !== manifest.target) fail('release channel or target does not match the staged state');
    if (compareSemver(manifest.version, existing.active.version) <= 0) fail(`release version must increase: active ${existing.active.version}, candidate ${manifest.version}`);
  }
  const relativeArtifact = ['releases', manifest.artifact.sha256, manifest.artifact.fileName];
  const storedPath = path.join(stateDir, ...relativeArtifact);
  mkdirSync(path.dirname(storedPath), { recursive: true });
  if (existsSync(storedPath)) {
    const existingArtifact = await hashFile(storedPath);
    if (existingArtifact.size !== manifest.artifact.size || existingArtifact.sha256 !== manifest.artifact.sha256) fail('existing staged artifact does not match signed digest');
  } else {
    const temporary = `${storedPath}.tmp-${process.pid}-${Date.now()}-${Math.random().toString(16).slice(2)}`;
    copyFileSync(artifactPath, temporary);
    const copied = await hashFile(temporary);
    if (copied.size !== manifest.artifact.size || copied.sha256 !== manifest.artifact.sha256) fail('copied artifact failed post-copy verification');
    renameSync(temporary, storedPath);
  }
  const active = releaseRecord(manifest, path.join(...relativeArtifact), keyId);
  const next = {
    schemaVersion: STATE_SCHEMA,
    channel: manifest.channel,
    target: manifest.target,
    active,
    previous: existing?.active || null,
    history: [
      ...(existing?.history || []),
      { action: 'stage', atMs, fromVersion: existing?.active?.version || null, toVersion: manifest.version, sha256: manifest.artifact.sha256 },
    ],
  };
  writeStateAtomically(stateDir, next);
  return { state: next, artifactPath: storedPath };
}

export async function rollbackRelease(stateDir, { atMs = Date.now() } = {}) {
  if (!Number.isSafeInteger(atMs) || atMs <= 0) fail('rollback timestamp must be a positive safe integer');
  const existing = loadReleaseState(stateDir);
  if (!existing?.active) fail('no active release is staged');
  if (!existing.previous) fail('no previous release is available for rollback');
  const previousArtifactPath = await verifyStoredArtifact(stateDir, existing.previous);
  const next = {
    ...existing,
    active: existing.previous,
    previous: existing.active,
    history: [
      ...existing.history,
      { action: 'rollback', atMs, fromVersion: existing.active.version, toVersion: existing.previous.version, sha256: existing.previous.sha256 },
    ],
  };
  writeStateAtomically(stateDir, next);
  return { state: next, artifactPath: previousArtifactPath };
}

function parseOptions(args) {
  const options = {};
  for (let index = 0; index < args.length; index += 2) {
    const key = args[index];
    const value = args[index + 1];
    if (!key?.startsWith('--') || value === undefined || value.startsWith('--')) fail(`invalid option: ${key || '(empty)'}`);
    const name = key.slice(2);
    if (name in options) fail(`duplicate option: ${key}`);
    options[name] = value;
  }
  return options;
}

function requiredOption(options, name) {
  if (!options[name]) fail(`missing option: --${name}`);
  return options[name];
}

function allowedOptions(options, names) {
  const allowed = new Set(names);
  for (const name of Object.keys(options)) {
    if (!allowed.has(name)) fail(`unsupported option: --${name}`);
  }
}

function writeJson(filePath, value) {
  mkdirSync(path.dirname(path.resolve(filePath)), { recursive: true });
  writeFileSync(filePath, `${JSON.stringify(value, null, 2)}\n`, { mode: 0o600 });
}

export async function runCli(argv) {
  const [command, ...rest] = argv;
  const options = parseOptions(rest);
  if (command === 'keygen') {
    allowedOptions(options, ['private-key', 'public-key']);
    const privatePath = path.resolve(requiredOption(options, 'private-key'));
    const publicPath = path.resolve(requiredOption(options, 'public-key'));
    if (privatePath === publicPath) fail('private and public key paths must differ');
    if (existsSync(privatePath) || existsSync(publicPath)) fail('refusing to overwrite an existing signing key');
    const keys = generateSigningKeyPair();
    mkdirSync(path.dirname(privatePath), { recursive: true });
    mkdirSync(path.dirname(publicPath), { recursive: true });
    writeFileSync(privatePath, keys.privateKeyPem, { flag: 'wx', mode: 0o600 });
    writeFileSync(publicPath, keys.publicKeyPem, { flag: 'wx', mode: 0o644 });
    return { privateKey: privatePath, publicKey: publicPath };
  }
  if (command === 'sign') {
    allowedOptions(options, ['artifact', 'private-key', 'version', 'channel', 'target', 'published-at-ms', 'notes', 'out']);
    const artifactPath = path.resolve(requiredOption(options, 'artifact'));
    const privateKeyPem = readFileSync(requiredOption(options, 'private-key'), 'utf8');
    const artifact = { fileName: path.basename(artifactPath), ...(await hashFile(artifactPath)) };
    const publishedAtMs = options['published-at-ms'] === undefined ? Date.now() : Number(options['published-at-ms']);
    const manifest = signReleaseManifest({
      privateKeyPem,
      channel: requiredOption(options, 'channel'),
      target: requiredOption(options, 'target'),
      version: requiredOption(options, 'version'),
      publishedAtMs,
      artifact,
      ...(options.notes === undefined ? {} : { notes: options.notes }),
    });
    const outputPath = path.resolve(requiredOption(options, 'out'));
    writeJson(outputPath, manifest);
    return { manifest: outputPath, artifact };
  }
  if (command === 'verify') {
    allowedOptions(options, ['manifest', 'public-key', 'artifact']);
    const manifest = JSON.parse(readFileSync(requiredOption(options, 'manifest'), 'utf8'));
    const publicKeyPem = readFileSync(requiredOption(options, 'public-key'), 'utf8');
    const verified = await verifyReleaseManifest(manifest, publicKeyPem, requiredOption(options, 'artifact'));
    return { verified: true, ...verified };
  }
  if (command === 'stage') {
    allowedOptions(options, ['state-dir', 'manifest', 'public-key', 'artifact', 'at-ms']);
    return await stageRelease(requiredOption(options, 'state-dir'), {
      manifestPath: requiredOption(options, 'manifest'),
      publicKeyPath: requiredOption(options, 'public-key'),
      artifactPath: requiredOption(options, 'artifact'),
      ...(options['at-ms'] === undefined ? {} : { atMs: Number(options['at-ms']) }),
    });
  }
  if (command === 'rollback') {
    allowedOptions(options, ['state-dir', 'at-ms']);
    return await rollbackRelease(requiredOption(options, 'state-dir'), options['at-ms'] === undefined ? {} : { atMs: Number(options['at-ms']) });
  }
  if (command === 'status') {
    allowedOptions(options, ['state-dir']);
    const state = loadReleaseState(requiredOption(options, 'state-dir'));
    if (!state) fail('no release state is staged');
    const artifactPath = await verifyStoredArtifact(requiredOption(options, 'state-dir'), state.active);
    return { state, artifactPath };
  }
  fail(`unknown command: ${command || '(empty)'}`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  try {
    const result = await runCli(process.argv.slice(2));
    process.stdout.write(`${JSON.stringify(result, null, 2)}\n`);
  } catch (error) {
    process.stderr.write(`release update rejected: ${error.message}\n`);
    process.exitCode = 1;
  }
}
