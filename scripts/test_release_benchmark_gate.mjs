import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { BenchmarkInputError, RESULTS_SCHEMA, evaluateBenchmarkGate } from './release_benchmark_gate.mjs';

const scriptPath = fileURLToPath(new URL('./release_benchmark_gate.mjs', import.meta.url));
let assertions = 0;
const check = (condition, message) => {
  assertions += 1;
  assert.ok(condition, message);
};

function task(index, platform, surface) {
  return {
    id: `${platform}-${surface}-${index}`,
    platform,
    surface,
    standard: true,
    evidence: 'fixture',
    outcome: 'direct_success',
    startedAtMs: 1000,
    completedAtMs: 11000,
    structureLatencyMs: 1000,
    rebuildLatencyMs: 10000,
    expandCollapseLatencyMs: 50,
    coldStartReadyMs: 10000,
    contractFields: 10,
    contractFieldsCorrect: 10,
    provenanceViolations: 0,
  };
}

function dataset() {
  const tasks = [];
  for (const platform of ['macos', 'windows']) {
    for (let index = 0; index < 150; index += 1) tasks.push(task(index, platform, index < 75 ? 'web' : 'native'));
  }
  return { schemaVersion: RESULTS_SCHEMA, tasks };
}

const passing = evaluateBenchmarkGate(dataset(), { allowFixtures: true });
check(passing.passed && passing.failures.length === 0, 'well-formed fixture dataset must pass gate logic in explicit fixture-test mode');
check(passing.quotas.tasks === 300 && passing.quotas.platforms.macos.web === 75 && passing.quotas.platforms.windows.native === 75, 'quota report must reflect 150 per platform and about 75 per surface');
check(passing.metrics.directSuccessRate === 1 && passing.metrics.contractFieldAccuracy === 1, 'success and contract metrics must be computed');
check(passing.metrics.structureP95Ms === 1000 && passing.metrics.expandCollapseP95Ms === 50, 'P95 metrics must be computed');
check(!evaluateBenchmarkGate(dataset()).passed, 'fixture datasets must fail the real release gate by default');

const tooFew = dataset();
tooFew.tasks.pop();
check(evaluateBenchmarkGate(tooFew, { allowFixtures: true }).failures.some(item => item.includes('task count must be 300')), '299 tasks must fail');

const quota = dataset();
quota.tasks[0].platform = 'windows';
check(evaluateBenchmarkGate(quota, { allowFixtures: true }).failures.some(item => item.includes('macos task count must be 150')), 'platform imbalance must fail');

const failures = dataset();
for (let index = 0; index < 61; index += 1) failures.tasks[index].outcome = 'failure';
check(evaluateBenchmarkGate(failures, { allowFixtures: true }).failures.some(item => item.includes('direct success rate')), 'direct success below 80% must fail');

const contract = dataset();
for (let index = 0; index < 151; index += 1) contract.tasks[index].contractFieldsCorrect = 9;
check(evaluateBenchmarkGate(contract, { allowFixtures: true }).failures.some(item => item.includes('contract field accuracy')), 'contract field accuracy below 95% must fail');

const provenance = dataset();
provenance.tasks[0].provenanceViolations = 1;
check(evaluateBenchmarkGate(provenance, { allowFixtures: true }).failures.some(item => item.includes('provenance violations')), 'any provenance violation must fail');

const latency = dataset();
for (let index = 0; index < 16; index += 1) latency.tasks[index].structureLatencyMs = 2000;
check(evaluateBenchmarkGate(latency, { allowFixtures: true }).failures.some(item => item.includes('structure P95')), 'structure P95 at/above 2s must fail');

const slow = dataset();
for (const item of slow.tasks) item.completedAtMs = 32000;
check(evaluateBenchmarkGate(slow, { allowFixtures: true }).failures.some(item => item.includes('average duration')), 'average duration above 30s must fail');

const synthetic = dataset();
for (const item of synthetic.tasks) item.evidence = 'synthetic';
check(evaluateBenchmarkGate(synthetic, { allowFixtures: true }).failures.some(item => item.includes('synthetic tasks are never')), 'synthetic tasks must never pass');

const duplicate = dataset();
duplicate.tasks[1].id = duplicate.tasks[0].id;
assertions += 1;
assert.throws(() => evaluateBenchmarkGate(duplicate, { allowFixtures: true }), BenchmarkInputError);

const temp = mkdtempSync(path.join(os.tmpdir(), 'supernova-benchmark-gate-'));
try {
  const input = path.join(temp, 'results.json');
  writeFileSync(input, JSON.stringify(dataset()));
  const cli = spawnSync(process.execPath, [scriptPath, '--results', input], { encoding: 'utf8' });
  check(cli.status === 1, 'CLI must return gate failure code 1 for fixture-only evidence');
  const report = JSON.parse(cli.stdout);
  check(report.passed === false && report.failures.some(item => item.includes('requires 300 real tasks')), 'CLI must emit JSON failure report without fixture bypass');
} finally {
  rmSync(temp, { recursive: true, force: true });
}

console.log(`release benchmark gate tests passed: ${assertions} assertions`);
