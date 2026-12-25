import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const script = fileURLToPath(new URL('./release_benchmark_recorder.mjs', import.meta.url));
const temp = mkdtempSync(path.join(os.tmpdir(), 'supernova-benchmark-recorder-'));
const file = path.join(temp, 'results.json');
let assertions = 0;
const check = (condition, message) => { assertions += 1; assert.ok(condition, message); };
const run = args => {
  const result = spawnSync(process.execPath, [script, ...args], { encoding: 'utf8' });
  return { ...result, json: result.stdout ? JSON.parse(result.stdout) : null };
};
const recordArgs = [
  '--platform', 'macos', '--surface', 'web', '--standard', 'true', '--evidence', 'real',
  '--outcome', 'direct_success', '--started-at-ms', '1000', '--completed-at-ms', '11000',
  '--structure-ms', '900', '--rebuild-ms', '8000', '--expand-ms', '40', '--cold-start-ms', '9000',
  '--contract-fields', '10', '--contract-correct', '10',
];

try {
  const init = run(['init', '--file', file]);
  check(init.status === 0 && init.json.tasks.length === 0, 'init must create empty results document');
  check(run(['init', '--file', file]).status !== 0, 'init must refuse overwrite');

  const first = run(['record', '--file', file, ...recordArgs]);
  check(first.status === 0 && first.json.id === 'macos-web-001', 'record must allocate deterministic id');
  check(first.json.evidence === 'real' && first.json.outcome === 'direct_success', 'record must persist supplied evidence/outcome');
  const second = run(['record', '--file', file, ...recordArgs]);
  check(second.status === 0 && second.json.id === 'macos-web-002', 'second record must allocate next id');

  let status = run(['status', '--file', file]);
  check(status.status === 0 && status.json.tasks === 2 && status.json.remainingTotal === 298, 'status must count recorded tasks');
  check(status.json.platforms.macos.web === 2 && status.json.readyForGate === false, 'status must report quota progress');

  const before = readFileSync(file, 'utf8');
  const invalid = run(['record', '--file', file, ...recordArgs, '--outcome', 'made_up']);
  check(invalid.status !== 0 && invalid.stderr.includes('unsupported outcome'), 'invalid task must be rejected');
  check(readFileSync(file, 'utf8') === before, 'rejected record must not modify file');

  const duplicate = run(['record', '--file', file, ...recordArgs, '--id', second.json.id]);
  check(duplicate.status !== 0 && duplicate.stderr.includes('duplicate task id'), 'duplicate id must be rejected');

  console.log(`release benchmark recorder tests passed: ${assertions} assertions`);
} finally {
  rmSync(temp, { recursive: true, force: true });
}
