#!/usr/bin/env node
import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { RESULTS_SCHEMA, evaluateBenchmarkGate } from './release_benchmark_gate.mjs';

function fail(message) {
  throw new Error(message);
}

function options(argv) {
  const result = {};
  for (let index = 0; index < argv.length; index += 2) {
    const flag = argv[index];
    const value = argv[index + 1];
    if (!flag?.startsWith('--') || value === undefined || value.startsWith('--') || flag in result) fail(`invalid option: ${flag}`);
    result[flag.slice(2)] = value;
  }
  return result;
}

function required(opts, name) {
  if (opts[name] === undefined || opts[name] === '') fail(`missing option: --${name}`);
  return opts[name];
}

function numberOption(opts, name) {
  const value = Number(required(opts, name));
  if (!Number.isFinite(value)) fail(`--${name} must be numeric`);
  return value;
}

function loadFile(file) {
  if (!existsSync(file)) fail(`benchmark file does not exist: ${file}`);
  const data = JSON.parse(readFileSync(file, 'utf8'));
  if (data.schemaVersion !== RESULTS_SCHEMA || !Array.isArray(data.tasks)) fail('benchmark file has invalid schema');
  return data;
}

function writeAtomic(file, data) {
  mkdirSync(path.dirname(path.resolve(file)), { recursive: true });
  const temporary = `${file}.tmp-${process.pid}-${Date.now()}`;
  writeFileSync(temporary, `${JSON.stringify(data, null, 2)}\n`);
  renameSync(temporary, file);
}

function nextId(tasks, platform, surface) {
  const used = new Set(tasks.map(task => task.id));
  const prefix = `${platform}-${surface}`;
  for (let index = 1; index <= 999; index += 1) {
    const candidate = `${prefix}-${String(index).padStart(3, '0')}`;
    if (!used.has(candidate)) return candidate;
  }
  fail(`cannot allocate a unique task id for ${prefix}`);
}

export function initializeBenchmark(file) {
  if (existsSync(file)) fail(`refusing to overwrite existing benchmark file: ${file}`);
  const data = { schemaVersion: RESULTS_SCHEMA, tasks: [] };
  writeAtomic(file, data);
  return data;
}

export function recordTask(file, opts) {
  const data = loadFile(file);
  const platform = required(opts, 'platform');
  const surface = required(opts, 'surface');
  const task = {
    id: opts.id || nextId(data.tasks, platform, surface),
    platform,
    surface,
    standard: required(opts, 'standard') === 'true',
    evidence: required(opts, 'evidence'),
    outcome: required(opts, 'outcome'),
    startedAtMs: numberOption(opts, 'started-at-ms'),
    completedAtMs: numberOption(opts, 'completed-at-ms'),
    structureLatencyMs: numberOption(opts, 'structure-ms'),
    rebuildLatencyMs: numberOption(opts, 'rebuild-ms'),
    expandCollapseLatencyMs: numberOption(opts, 'expand-ms'),
    coldStartReadyMs: numberOption(opts, 'cold-start-ms'),
    contractFields: numberOption(opts, 'contract-fields'),
    contractFieldsCorrect: numberOption(opts, 'contract-correct'),
    provenanceViolations: opts['provenance-violations'] === undefined ? 0 : numberOption(opts, 'provenance-violations'),
  };
  if (opts.standard !== 'true' && opts.standard !== 'false') fail('--standard must be true or false');
  evaluateBenchmarkGate({ schemaVersion: RESULTS_SCHEMA, tasks: [task] }, { allowFixtures: true });
  if (data.tasks.some(existing => existing.id === task.id)) fail(`duplicate task id: ${task.id}`);
  data.tasks.push(task);
  writeAtomic(file, data);
  return task;
}

export function benchmarkStatus(file) {
  const data = loadFile(file);
  const platforms = Object.fromEntries(['macos', 'windows'].map(platform => [platform, { total: 0, web: 0, native: 0 }]));
  for (const task of data.tasks) {
    if (!platforms[task.platform] || !['web', 'native'].includes(task.surface)) fail(`task has invalid platform/surface: ${task.id}`);
    platforms[task.platform].total += 1;
    platforms[task.platform][task.surface] += 1;
  }
  return {
    schemaVersion: 'supernova.release-benchmark-progress/v1',
    tasks: data.tasks.length,
    remainingTotal: Math.max(0, 300 - data.tasks.length),
    platforms,
    readyForGate: data.tasks.length === 300
      && ['macos', 'windows'].every(platform => platforms[platform].total === 150 && platforms[platform].web >= 60 && platforms[platform].web <= 90 && platforms[platform].native >= 60 && platforms[platform].native <= 90),
  };
}

export function runCli(argv) {
  const [command, ...rest] = argv;
  const opts = options(rest);
  if (command === 'init') {
    const file = required(opts, 'file');
    return { file, ...initializeBenchmark(file) };
  }
  if (command === 'record') return recordTask(required(opts, 'file'), opts);
  if (command === 'status') return benchmarkStatus(required(opts, 'file'));
  fail(`unknown command: ${command || '(empty)'}`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  try {
    process.stdout.write(`${JSON.stringify(runCli(process.argv.slice(2)), null, 2)}\n`);
  } catch (error) {
    process.stderr.write(`benchmark recorder error: ${error.message}\n`);
    process.exitCode = 1;
  }
}
