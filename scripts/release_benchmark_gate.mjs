#!/usr/bin/env node
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

export const RESULTS_SCHEMA = 'supernova.release-benchmark-results/v1';

const OUTCOMES = new Set(['direct_success', 'assisted_success', 'failure']);
const PLATFORMS = ['macos', 'windows'];
const SURFACES = ['web', 'native'];

export class BenchmarkInputError extends Error {}

function invalid(message) {
  throw new BenchmarkInputError(message);
}

function finiteNonNegative(value, field, id) {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0) invalid(`${id}: ${field} must be a finite non-negative number`);
}

function nonNegativeInteger(value, field, id) {
  if (!Number.isSafeInteger(value) || value < 0) invalid(`${id}: ${field} must be a non-negative safe integer`);
}

function validateTask(task, index) {
  if (!task || typeof task !== 'object' || Array.isArray(task)) invalid(`task ${index} must be an object`);
  if (typeof task.id !== 'string' || task.id.trim() === '') invalid(`task ${index}: id is required`);
  const id = task.id;
  if (!PLATFORMS.includes(task.platform)) invalid(`${id}: unsupported platform ${task.platform}`);
  if (!SURFACES.includes(task.surface)) invalid(`${id}: unsupported surface ${task.surface}`);
  if (typeof task.standard !== 'boolean') invalid(`${id}: standard must be boolean`);
  if (!['real', 'fixture', 'synthetic'].includes(task.evidence)) invalid(`${id}: unsupported evidence mode ${task.evidence}`);
  if (!OUTCOMES.has(task.outcome)) invalid(`${id}: unsupported outcome ${task.outcome}`);
  finiteNonNegative(task.startedAtMs, 'startedAtMs', id);
  finiteNonNegative(task.completedAtMs, 'completedAtMs', id);
  if (task.completedAtMs < task.startedAtMs) invalid(`${id}: completedAtMs precedes startedAtMs`);
  for (const field of ['structureLatencyMs', 'rebuildLatencyMs', 'expandCollapseLatencyMs', 'coldStartReadyMs']) finiteNonNegative(task[field], field, id);
  for (const field of ['contractFields', 'contractFieldsCorrect', 'provenanceViolations']) nonNegativeInteger(task[field], field, id);
  if (task.contractFieldsCorrect > task.contractFields) invalid(`${id}: contractFieldsCorrect exceeds contractFields`);
}

function p95(values) {
  if (values.length === 0) return null;
  const sorted = [...values].sort((left, right) => left - right);
  return sorted[Math.ceil(sorted.length * 0.95) - 1];
}

function sum(values) {
  return values.reduce((total, value) => total + value, 0);
}

export function evaluateBenchmarkGate(dataset, { allowFixtures = false } = {}) {
  if (!dataset || typeof dataset !== 'object' || Array.isArray(dataset)) invalid('benchmark dataset must be an object');
  if (dataset.schemaVersion !== RESULTS_SCHEMA) invalid(`unsupported benchmark schema: ${dataset.schemaVersion}`);
  if (!Array.isArray(dataset.tasks)) invalid('benchmark tasks must be an array');
  const tasks = dataset.tasks;
  tasks.forEach(validateTask);
  const ids = new Set();
  for (const task of tasks) {
    if (ids.has(task.id)) invalid(`duplicate task id: ${task.id}`);
    ids.add(task.id);
  }

  const failures = [];
  if (tasks.length !== 300) failures.push(`task count must be 300, got ${tasks.length}`);
  const quota = Object.fromEntries(PLATFORMS.map(platform => [platform, Object.fromEntries(SURFACES.map(surface => [surface, 0]))]));
  for (const task of tasks) quota[task.platform][task.surface] += 1;
  for (const platform of PLATFORMS) {
    const total = sum(SURFACES.map(surface => quota[platform][surface]));
    if (total !== 150) failures.push(`${platform} task count must be 150, got ${total}`);
    for (const surface of SURFACES) {
      if (quota[platform][surface] < 60 || quota[platform][surface] > 90) failures.push(`${platform} ${surface} quota must be about 75 (60..90), got ${quota[platform][surface]}`);
    }
  }
  const nonReal = tasks.filter(task => task.evidence !== 'real').length;
  if (nonReal > 0 && !allowFixtures) failures.push(`release evidence requires 300 real tasks; found ${nonReal} fixture/synthetic task(s)`);
  if (tasks.some(task => task.evidence === 'synthetic')) failures.push('synthetic tasks are never release evidence');

  const standard = tasks.filter(task => task.standard);
  const directSuccesses = tasks.filter(task => task.outcome === 'direct_success').length;
  const assistedSuccesses = tasks.filter(task => task.outcome !== 'failure').length;
  const standardDirect = standard.filter(task => task.outcome === 'direct_success').length;
  const standardAssisted = standard.filter(task => task.outcome !== 'failure').length;
  const directRate = tasks.length ? directSuccesses / tasks.length : 0;
  const allAssistedRate = tasks.length ? assistedSuccesses / tasks.length : 0;
  const standardDirectRate = standard.length ? standardDirect / standard.length : 0;
  const standardAssistedRate = standard.length ? standardAssisted / standard.length : 0;
  const durationSeconds = tasks.map(task => (task.completedAtMs - task.startedAtMs) / 1000);
  const averageDurationSeconds = durationSeconds.length ? sum(durationSeconds) / durationSeconds.length : 0;
  const contractFields = sum(tasks.map(task => task.contractFields));
  const contractCorrect = sum(tasks.map(task => task.contractFieldsCorrect));
  const contractAccuracy = contractFields ? contractCorrect / contractFields : 0;
  const provenanceViolations = sum(tasks.map(task => task.provenanceViolations));
  const latency = {
    structureP95Ms: p95(tasks.map(task => task.structureLatencyMs)),
    rebuildP95Ms: p95(tasks.map(task => task.rebuildLatencyMs)),
    expandCollapseP95Ms: p95(tasks.map(task => task.expandCollapseLatencyMs)),
    coldStartReadyP95Ms: p95(tasks.map(task => task.coldStartReadyMs)),
  };

  if (standard.length === 0) failures.push('at least one standard task is required');
  if (directRate < 0.8) failures.push(`direct success rate must be >= 0.80, got ${directRate.toFixed(4)}`);
  if (standardAssistedRate < 0.9) failures.push(`standard assisted success rate must be >= 0.90, got ${standardAssistedRate.toFixed(4)}`);
  if (allAssistedRate < 0.85) failures.push(`all-task assisted success rate must be >= 0.85, got ${allAssistedRate.toFixed(4)}`);
  if (averageDurationSeconds > 30) failures.push(`average duration must be <= 30s, got ${averageDurationSeconds.toFixed(2)}s`);
  if (contractAccuracy < 0.95) failures.push(`contract field accuracy must be >= 0.95, got ${contractAccuracy.toFixed(4)}`);
  if (provenanceViolations !== 0) failures.push(`provenance violations must be 0, got ${provenanceViolations}`);
  if (latency.structureP95Ms !== null && latency.structureP95Ms >= 2000) failures.push(`structure P95 must be < 2000ms, got ${latency.structureP95Ms}ms`);
  if (latency.rebuildP95Ms !== null && latency.rebuildP95Ms > 20000) failures.push(`rebuild P95 must be <= 20000ms, got ${latency.rebuildP95Ms}ms`);
  if (latency.expandCollapseP95Ms !== null && latency.expandCollapseP95Ms > 100) failures.push(`expand/collapse P95 must be <= 100ms, got ${latency.expandCollapseP95Ms}ms`);
  if (latency.coldStartReadyP95Ms !== null && latency.coldStartReadyP95Ms > 15000) failures.push(`cold-start ready P95 must be <= 15000ms, got ${latency.coldStartReadyP95Ms}ms`);

  return {
    schemaVersion: 'supernova.release-benchmark-gate/v1',
    passed: failures.length === 0,
    failures,
    quotas: { tasks: tasks.length, platforms: quota, nonRealTasks: nonReal, standardTasks: standard.length },
    metrics: {
      directSuccessRate: directRate,
      allAssistedSuccessRate: allAssistedRate,
      standardDirectSuccessRate: standardDirectRate,
      standardAssistedSuccessRate: standardAssistedRate,
      averageDurationSeconds,
      contractFieldAccuracy: contractAccuracy,
      provenanceViolations,
      ...latency,
    },
  };
}

function runCli(argv) {
  const options = {};
  for (let index = 0; index < argv.length; index += 2) {
    const flag = argv[index];
    const value = argv[index + 1];
    if (!['--results', '--out'].includes(flag) || value === undefined || value.startsWith('--') || flag in options) invalid(`invalid CLI option: ${flag}`);
    options[flag] = value;
  }
  if (!options['--results']) invalid('usage: release_benchmark_gate.mjs --results FILE [--out FILE]');
  const dataset = JSON.parse(readFileSync(options['--results'], 'utf8'));
  const report = evaluateBenchmarkGate(dataset);
  const output = `${JSON.stringify(report, null, 2)}\n`;
  if (options['--out']) {
    mkdirSync(path.dirname(path.resolve(options['--out'])), { recursive: true });
    writeFileSync(options['--out'], output);
  }
  process.stdout.write(output);
  process.exitCode = report.passed ? 0 : 1;
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  try {
    runCli(process.argv.slice(2));
  } catch (error) {
    process.stderr.write(`benchmark gate error: ${error.message}\n`);
    process.exitCode = 2;
  }
}
