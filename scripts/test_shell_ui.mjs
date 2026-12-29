import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';

const html = fs.readFileSync(new URL('../apps/shell/ui/index.html', import.meta.url), 'utf8');
const scriptMatch = html.match(/<script>([\s\S]*?)<\/script>/);
assert.ok(scriptMatch, 'shell UI script must exist');

class MockElement {
  constructor(tagName, id = '') {
    this.tagName = tagName.toUpperCase();
    this.id = id;
    this.className = '';
    this.textContent = '';
    this.value = '';
    this.checked = false;
    this.disabled = false;
    this.hidden = false;
    this.style = {};
    this.children = [];
    this.listeners = new Map();
  }

  setAttribute(name, value) {
    this[name] = String(value);
  }

  getAttribute(name) {
    return Object.hasOwn(this, name) ? this[name] : null;
  }

  addEventListener(type, listener) {
    const listeners = this.listeners.get(type) || [];
    listeners.push(listener);
    this.listeners.set(type, listeners);
  }

  replaceChildren(...children) {
    this.children = children;
    if (this.tagName === 'SELECT' && children.length > 0 && !children.some(child => child.value === this.value)) {
      this.value = children[0].value;
    }
  }

  append(...children) {
    this.children.push(...children);
  }

  async trigger(type, payload = {}) {
    if (this.disabled && type === 'click') return;
    const event = { ...payload, payload };
    for (const listener of this.listeners.get(type) || []) {
      await listener(event);
    }
  }
}

class MockCanvas extends MockElement {
  constructor(tagName, id = '') {
    super(tagName, id);
    this.width = 1;
    this.height = 1;
    this.operations = [];
    this.context2d = null;
  }

  getContext() {
    if (!this.context2d) {
      const record = type => (...args) => this.operations.push({ type, args });
      this.context2d = {
        clearRect: record('clearRect'),
        drawImage: record('drawImage'),
        fillRect: record('fillRect'),
        strokeRect: record('strokeRect'),
        fillText: record('fillText'),
        setLineDash: record('setLineDash'),
        save: record('save'),
        restore: record('restore'),
      };
      this.context2d.operations = this.operations;
    }
    return this.context2d;
  }

  getBoundingClientRect() {
    return { left: 0, top: 0, width: 10, height: 10 };
  }
}

class MockImage {
  set src(value) {
    this._src = value;
    queueMicrotask(() => this.onload?.());
  }
}

const elements = new Map();
for (const match of html.matchAll(/\bid="([^"]+)"/g)) {
  const id = match[1];
  const escaped = id.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const tag = html.match(new RegExp(`<([a-z0-9-]+)[^>]*\\bid="${escaped}"[^>]*>`, 'i'));
  const tagName = tag?.[1] || 'div';
  const element = tagName.toLowerCase() === 'canvas'
    ? new MockCanvas(tagName, id)
    : new MockElement(tagName, id);
  element.hidden = /\bhidden\b/.test(tag?.[0] || '');
  element.disabled = /\bdisabled\b/.test(tag?.[0] || '');
  for (const attr of ['placeholder', 'aria-label']) {
    const value = tag?.[0]?.match(new RegExp(`${attr}="([^"]+)"`))?.[1];
    if (value) element.setAttribute(attr, value);
  }
  elements.set(id, element);
}

const document = {
  documentElement: { lang: 'zh-CN' },
  querySelector(selector) {
    assert.ok(selector.startsWith('#'), `unsupported selector: ${selector}`);
    const element = elements.get(selector.slice(1));
    assert.ok(element, `missing UI element: ${selector}`);
    return element;
  },
  createElement(tagName) {
    return tagName.toLowerCase() === 'canvas' ? new MockCanvas(tagName) : new MockElement(tagName);
  },
  querySelectorAll(selector) {
    const tags = selector.split(',').map(tag => tag.trim().toLowerCase());
    return [...elements.values()].filter(element => tags.includes(element.tagName.toLowerCase()));
  },
};

const node = (label, provenance = 'generated') => ({
  targetId: 'ax:save',
  parentId: null,
  role: 'button',
  label,
  state: 'enabled',
  bbox: [0.1, 0.2, 0.3, 0.4],
  zIndex: 1,
  notes: [],
  excluded: false,
  visibility: 'visible',
  visibleRatio: 1,
  occludedBy: [],
  provenance,
  confidence: 0.9,
  cropRef: 'assets/crops/save.png',
  maskRef: 'assets/masks/save.png',
});

const captureView = {
  state: 'watching',
  bufferedFrames: 1,
  bufferedBytes: 48,
  oldestFrameMs: 10,
  newestFrameMs: 10,
};

const structureView = {
  evidenceId: 'ev_test',
  primaryFrameId: 'frame-1',
  engineVersion: 'test-engine',
  nodes: [node('Save')],
  derivedNodes: [],
  unknowns: [],
};
let editorStructure = structureView;

const version = (id, current, depth) => ({
  versionId: id,
  parentVersionId: depth > 1 ? 'v1' : null,
  depth,
  status: 'draft',
  isCurrent: current,
  createdAtMs: depth,
});

const replayView = (selected = 'v2') => ({
  revision: 2,
  availableRevisions: [1, 2],
  projectId: 'supernova',
  evidenceId: 'ev_test',
  primaryFrameId: 'frame-1',
  frames: 1,
  versions: 2,
  availableEvidences: [
    { evidenceId: 'ev_old', primaryFrameId: 'frame-0', frames: 1, versions: 1, latestVersionAtMs: 1, isLatest: false },
    { evidenceId: 'ev_test', primaryFrameId: 'frame-1', frames: 1, versions: 2, latestVersionAtMs: 2, isLatest: true },
  ],
  currentVersionId: 'v2',
  selectedVersionId: selected,
  availableVersions: [version('v1', false, 1), version('v2', true, 2)],
  generation: {
    modelVersion: selected === 'v1' ? 'observed-structure' : 'regenerated',
    pipelineVersion: 'test-engine',
    generatedAtMs: 10,
  },
  corrections: selected === 'v1' ? 1 : 0,
  refinedMasks: 1,
  assets: 5,
  contracts: [],
  candidates: [],
  structure: {
    ...structureView,
    evidenceId: 'ev_test',
    nodes: [node(selected === 'v1' ? 'Persist' : 'Regenerated', selected === 'v1' ? 'user_provided' : 'generated')],
  },
});

const approvedReplay = {
  ...replayView('v2'),
  revision: 3,
  contracts: [{
    taskId: 'task_save',
    status: 'approved',
    goal: 'Activate Save',
    targetIds: ['ax:save'],
    operation: 'activate',
    approvedBy: 'local_user',
  }],
};

const calls = [];
let nextOpenError = false;
let candidateLayers = [];
let importProposalError = '';
let autostartEnabled = true;
let autostartError = '';
let pickedNativePath = null;
let nativePickerError = '';
let releaseVerificationAvailable = true;
let releaseVerificationError = '';
let releaseStageError = '';
let releaseRollbackError = '';
let releaseStatusError = '';
let modelCandidateError = '';
let contextPublishError = '';
let contextSearchError = '';
let contextVerifyError = '';
let contextIndexError = '';
let contextIndexFailure = false;
let contextSearchFixture = null;
let overlayPreviewError = '';
let modelAutoUpdate = true;
let modelPreferenceWarning = '';
let modelOpsError = '';
let modelAutoUpdateError = '';
const modelOpsView = () => ({
  activeModel: null,
  canaryModel: null,
  candidateModels: [],
  releaseCount: 0,
  autoUpdate: modelAutoUpdate,
  cloudInferenceAuthorized: false,
  trainingAuthorized: false,
  preferenceError: modelPreferenceWarning || null,
});
const tauri = {
  core: {
    async invoke(command, args = {}) {
      calls.push({ command, args });
      switch (command) {
        case 'get_capture_status': return captureView;
        case 'clear_capture': return captureView;
        case 'get_autostart_enabled': return autostartEnabled;
        case 'get_model_ops_status': {
          if (modelOpsError) throw new Error(modelOpsError);
          return modelOpsView();
        }
        case 'set_model_auto_update': {
          if (modelAutoUpdateError) throw new Error(modelAutoUpdateError);
          modelAutoUpdate = args.enabled;
          modelPreferenceWarning = '';
          return modelOpsView();
        }
        case 'set_ui_language': return null;
        case 'set_autostart_enabled': {
          if (autostartError) throw new Error(autostartError);
          autostartEnabled = args.enabled;
          return autostartEnabled;
        }
        case 'pick_native_path': {
          if (nativePickerError) throw new Error(nativePickerError);
          return pickedNativePath;
        }
        case 'verify_release_update': {
          if (releaseVerificationError) throw new Error(releaseVerificationError);
          return {
            version: releaseVerificationAvailable ? '0.1.0-alpha.3' : '0.1.0-alpha.1',
            currentVersion: '0.1.0-alpha.2',
            channel: 'internal',
            target: 'macos-arm64',
            available: releaseVerificationAvailable,
            artifactSha256: 'a'.repeat(64),
            artifactSize: 123,
            keyId: `sha256:${'b'.repeat(64)}`,
          };
        }
        case 'stage_verified_release': {
          if (releaseStageError) throw new Error(releaseStageError);
          return {
            schemaVersion: 'supernova.release-state/v1', channel: 'internal', target: 'macos-arm64',
            active: { version: '0.1.0-alpha.3', sha256: 'a'.repeat(64), artifactPath: `releases/${'a'.repeat(64)}/artifact.zip` },
            previous: null,
            history: [{ action: 'stage', atMs: 1, fromVersion: null, toVersion: '0.1.0-alpha.3', sha256: 'a'.repeat(64) }],
          };
        }
        case 'rollback_staged_release': {
          if (releaseRollbackError) throw new Error(releaseRollbackError);
          return {
            schemaVersion: 'supernova.release-state/v1', channel: 'internal', target: 'macos-arm64',
            active: { version: '0.1.0-alpha.3', sha256: 'a'.repeat(64) },
            previous: { version: '0.1.0-alpha.4', sha256: 'c'.repeat(64) },
            history: [{}, {}, {}],
          };
        }
        case 'get_staged_release_status': {
          if (releaseStatusError) throw new Error(releaseStatusError);
          return {
            schemaVersion: 'supernova.release-state/v1', channel: 'internal', target: 'macos-arm64',
            active: { version: '0.1.0-alpha.4', sha256: 'c'.repeat(64) },
            previous: { version: '0.1.0-alpha.3', sha256: 'a'.repeat(64) },
            history: [{}, {}],
          };
        }
        case 'freeze_capture': return {
          evidenceId: 'ev_test', frames: 1, nodes: 1, unknowns: 0, assets: 2,
        };
        case 'get_latest_structure': return editorStructure;
        case 'get_primary_frame_preview': {
          if (overlayPreviewError) throw new Error(overlayPreviewError);
          return {
            evidenceId: 'ev_test',
            frameId: 'frame-1',
            width: 100,
            height: 50,
            pngBase64: 'ZmFrZS1mcmFtZQ==',
          };
        }
        case 'set_structure_node_geometry': {
          editorStructure = {
            ...editorStructure,
            nodes: editorStructure.nodes.map(item => ({
              ...item,
              bbox: [args.xMin, args.yMin, args.xMax, args.yMax],
              provenance: 'user_provided',
            })),
          };
          return editorStructure;
        }
        case 'merge_structure_nodes': {
          editorStructure = {
            ...editorStructure,
            nodes: editorStructure.nodes.filter(node => !args.targetIds.includes(node.targetId)),
            derivedNodes: [
              ...(editorStructure.derivedNodes || []).filter(node => !args.targetIds.includes(node.targetId)),
              {
                ...node(args.resultingLabel || 'Merged group', 'user_provided'),
                targetId: args.resultingId,
                parentId: null,
                role: 'group',
                bbox: [0.1, 0.1, 0.9, 0.5],
              },
            ],
          };
          return editorStructure;
        }
        case 'load_project_into_editor': {
          editorStructure = {
            ...structureView,
            nodes: [node('Persist', 'user_provided')],
          };
          return editorStructure;
        }
        case 'list_refinable_masks': return [{
          sourceRef: 'assets/masks/test.png',
          width: 2,
          height: 2,
          changedPixels: 0,
          provenance: 'user_provided',
        }];
        case 'get_mask_preview': return {
          sourceRef: args.maskRef,
          width: 2,
          height: 2,
          changedPixels: 0,
          pngBase64: 'AA==',
        };
        case 'paint_mask_alpha': return {
          sourceRef: args.maskRef,
          width: 2,
          height: 2,
          changedPixels: 1,
          provenance: 'user_provided',
        };
        case 'save_project': return {
          revision: 1,
          path: '/tmp/project/revisions/1.json',
          evidenceId: 'ev_test',
          assets: 4,
          corrections: 1,
          refinedMasks: 1,
        };
        case 'import_project_bundle': return {
          ...replayView('v2'),
          revision: 1,
          contracts: [],
          candidates: [],
        };
        case 'open_project':
          if (nextOpenError) throw new Error('revision hash mismatch');
          return replayView('v2');
        case 'replay_project_version': return {
          ...replayView(args.versionId || 'v2'),
          evidenceId: args.evidenceId || 'ev_test',
          selectedVersionId: args.versionId || 'v2',
        };
        case 'set_current_project_version': {
          const switched = replayView(args.versionId);
          switched.revision = 4;
          switched.currentVersionId = args.versionId;
          switched.availableVersions = switched.availableVersions.map(version => ({
            ...version,
            isCurrent: version.versionId === args.versionId,
          }));
          return switched;
        }
        case 'restore_project_revision': return {
          ...replayView('v2'),
          revision: 5,
          availableRevisions: [1, 2, 5],
        };
        case 'verify_project_history': return {
          revisions: [1, 2, 5],
          latestRevision: 5,
        };
        case 'set_project_version_status': {
          const updated = replayView(args.versionId);
          updated.revision = 5;
          updated.availableVersions = updated.availableVersions.map(version => (
            version.versionId === args.versionId ? { ...version, status: args.status } : version
          ));
          return updated;
        }
        case 'compare_project_versions': return {
          left_id: args.leftVersionId,
          right_id: args.rightVersionId,
          same_evidence: true,
          same_payload: false,
          left_is_ancestor_of_right: true,
          right_is_ancestor_of_left: false,
          changed_targets: ['ax:save'],
          added_targets: [],
          removed_targets: [],
          changed_unknowns: [],
        };
        case 'preview_project_contract':
          if (!args.goal) {
            return {
              taskId: args.taskId,
              status: 'requires_clarification',
              issues: ['MissingGoal'],
              goal: null,
              targetIds: [],
              operation: null,
              evidenceId: 'ev_test',
            };
          }
          return {
            taskId: args.taskId,
            status: 'draft',
            issues: [],
            goal: args.goal,
            targetIds: args.targetIds,
            operation: args.operationKind,
            evidenceId: 'ev_test',
          };
        case 'save_project_contract_draft': return {
          ...replayView(args.versionId || 'v2'),
          revision: 4,
          contracts: [{
            taskId: args.taskId,
            status: args.goal ? 'draft' : 'requires_clarification',
            goal: args.goal || null,
            targetIds: args.targetIds,
            operation: args.operationKind || null,
            approvedBy: null,
          }],
        };
        case 'approve_project_contract': return approvedReplay;
        case 'publish_project_context': {
          if (contextPublishError) throw new Error(contextPublishError);
          return {
            taskId: args.taskId,
            evidenceId: args.evidenceId,
            contextRoot: args.contextRoot,
            bundleDir: `${args.contextRoot}/.supernova/tasks/${args.taskId}`,
            taskJsonPath: `${args.contextRoot}/.supernova/tasks/${args.taskId}/task.json`,
            taskMarkdownPath: `${args.contextRoot}/.supernova/tasks/${args.taskId}/task.md`,
            manifestPath: `${args.contextRoot}/.supernova/tasks/${args.taskId}/manifest.json`,
            indexPath: `${args.contextRoot}/.supernova/tasks/index.json`,
            clipboardReference: `Supernova approved task ${args.taskId} — read task.md`,
          };
        }
        case 'search_context_directory': {
          if (contextSearchError) throw new Error(contextSearchError);
          const entries = contextSearchFixture || [{
            taskId: 'task_save',
            title: 'Activate Save',
            status: 'approved',
            bundlePath: '.supernova/tasks/task_save',
            updatedAtMs: 123,
            bundleExists: true,
          }];
          return {
            contextRoot: args.contextRoot,
            indexPath: `${args.contextRoot}/.supernova/tasks/index.json`,
            query: args.query.trim(),
            totalIndexed: entries.length,
            entries,
          };
        }
        case 'verify_context_task': {
          if (contextVerifyError) throw new Error(contextVerifyError);
          return {
            taskId: args.taskId,
            bundleDir: `${args.contextRoot}/.supernova/tasks/${args.taskId}`,
            manifestPath: `${args.contextRoot}/.supernova/tasks/${args.taskId}/manifest.json`,
            files: 6,
          };
        }
        case 'verify_context_index': {
          if (contextIndexError) throw new Error(contextIndexError);
          return {
            contextRoot: args.contextRoot,
            indexPath: `${args.contextRoot}/.supernova/tasks/index.json`,
            indexed: 1,
            verified: contextIndexFailure ? 0 : 1,
            failures: contextIndexFailure ? [{ taskId: 'task_save', error: 'context bundle asset hash mismatch: task.md' }] : [],
          };
        }
        case 'generate_project_candidates': {
          candidateLayers = [{
            layerId: 'candidates-r7',
            evidenceId: args.evidenceId,
            baseVersionId: args.versionId,
            nodes: [{
              targetId: 'candidate:ax:save',
              parentId: 'ax:save',
              role: 'inferred_detail',
              label: 'Inspect Save',
              bbox: [0.1, 0.2, 0.3, 0.4],
              provenance: 'inferred',
              confidence: 0.35,
              evidenceRefs: ['ax:save'],
              review: 'pending',
            }],
          }];
          return { ...replayView(args.versionId), revision: 7, candidates: candidateLayers };
        }
        case 'generate_model_candidates': {
          if (modelCandidateError) throw new Error(modelCandidateError);
          candidateLayers = [{
            layerId: 'model-vision-ocr-r11',
            evidenceId: args.evidenceId,
            baseVersionId: args.versionId,
            nodes: [{
              targetId: 'model:vision-ocr:1',
              parentId: null,
              role: 'ocr_text',
              label: 'Save Project',
              bbox: [0.1, 0.2, 0.5, 0.3],
              provenance: 'inferred',
              confidence: 0.91,
              evidenceRefs: ['frame-1'],
              review: 'pending',
            }],
          }];
          return { ...replayView(args.versionId), revision: 11, candidates: candidateLayers };
        }
        case 'import_candidate_proposals': {
          if (importProposalError) throw new Error(importProposalError);
          candidateLayers = [{
            layerId: 'model-external_model-v1-r9',
            evidenceId: args.evidenceId,
            baseVersionId: args.versionId,
            nodes: [
              {
                targetId: 'model:candidate:save',
                parentId: 'ax:save',
                role: 'generated_action',
                label: 'Model proposed action',
                bbox: [0.2, 0.2, 0.4, 0.4],
                provenance: 'generated',
                confidence: 0.7,
                evidenceRefs: ['ax:save'],
                review: 'pending',
              },
              {
                targetId: 'model:candidate:unknown',
                parentId: null,
                role: 'inferred_region',
                label: 'Inferred region',
                bbox: [0.5, 0.5, 0.7, 0.7],
                provenance: 'inferred',
                confidence: 0.4,
                evidenceRefs: ['ax:save'],
                review: 'pending',
              },
            ],
          }];
          return { ...replayView(args.versionId), revision: 9, candidates: candidateLayers };
        }
        case 'review_project_candidate': {
          candidateLayers = candidateLayers.map(layer => layer.layerId !== args.layerId ? layer : {
            ...layer,
            nodes: layer.nodes.map(node => node.targetId !== args.targetId ? node : {
              ...node,
              review: args.decision,
            }),
          });
          return { ...replayView('v2'), revision: 8, candidates: candidateLayers };
        }
        case 'create_project_child_version': return {
          ...replayView('v3'),
          revision: 6,
          versions: 3,
          currentVersionId: 'v3',
          selectedVersionId: 'v3',
          availableVersions: [
            { versionId: 'v1', parentVersionId: null, depth: 1, status: 'draft', isCurrent: false, createdAtMs: 1 },
            { versionId: 'v2', parentVersionId: 'v1', depth: 2, status: 'approved', isCurrent: false, createdAtMs: 2 },
            { versionId: 'v3', parentVersionId: 'v2', depth: 3, status: 'draft', isCurrent: true, createdAtMs: 3 },
          ],
          contracts: approvedReplay.contracts,
        };
        case 'export_project_bundle': return {
          revision: 3,
          taskId: args.taskId,
          evidenceId: 'ev_test',
          outputDir: args.outputDir,
          manifestPath: `${args.outputDir}/manifest.json`,
          clipboardText: '# Task task_save\n\nActivate Save\n',
        };
        case 'verify_project_export': return {
          manifestPath: `${args.outputDir}/manifest.json`,
          taskId: 'task_save',
          evidenceId: 'ev_test',
          generatedAtMs: 10,
          files: 5,
        };
        case 'copy_export_markdown': return `Copied ${args.text.length} character(s) to the system clipboard.`;
        default: throw new Error(`unexpected command: ${command}`);
      }
    },
  },
  event: { listen() {} },
};

const storage = new Map();
const localStorage = {
  getItem(key) { return storage.has(key) ? storage.get(key) : null; },
  setItem(key, value) { storage.set(key, String(value)); },
};
const context = vm.createContext({
  document,
  window: { __TAURI__: tauri, localStorage },
  console,
  Image: MockImage,
  Promise,
  setTimeout,
});
vm.runInContext(scriptMatch[1], context, { filename: 'apps/shell/ui/index.html' });
await new Promise(resolve => setTimeout(resolve, 0));

const el = id => elements.get(id);
const lastCall = command => [...calls].reverse().find(call => call.command === command);
const commandCount = command => calls.filter(call => call.command === command).length;
let assertions = 0;
const check = (condition, message) => {
  assertions += 1;
  assert.ok(condition, message);
};

check(el('state').textContent === 'watching', 'initial capture status must render');
check(el('pause').disabled === false && el('resume').disabled === true, 'watching controls must match state');
check(document.documentElement.lang === 'zh-CN' && el('ui-language').value === 'zh-CN', 'UI language must default to Simplified Chinese');
el('pause').textContent = 'Pause';
context.applyLanguage('zh-CN');
check(el('pause').textContent === '暂停' && storage.get('supernova.ui.language') === 'zh-CN', 'Chinese language must translate controls and persist');
check(lastCall('set_ui_language').args.language === 'zh-CN', 'Chinese language must update the native window title command');
check(el('node-note').getAttribute('placeholder') === '追加用户备注' && el('project-dir').getAttribute('aria-label') === '本地项目目录', 'Chinese language must translate placeholders and aria labels');
check(el('tree-query').getAttribute('placeholder') === '按标签、ID、角色、状态筛选' && el('tree-provenance').getAttribute('aria-label') === '按来源筛选', 'Chinese language must translate structure filter controls');
check(el('frame-overlay').getAttribute('aria-label') === '冻结帧叠加层；点击重叠目标可循环选择', 'Chinese language must translate frozen frame overlay');
check(el('context-sort').getAttribute('aria-label') === '排序上下文搜索结果', 'Chinese language must translate context sort control');
check(el('model-auto-update').getAttribute('aria-label') === '允许模型自动更新', 'Chinese language must translate model auto-update control');
el('ui-language').value = 'en';
await el('ui-language').trigger('change');
check(el('pause').textContent === 'Pause' && document.documentElement.lang === 'en', 'English language must restore source copy');
check(lastCall('set_ui_language').args.language === 'en', 'English language must update the native window title command');
check(el('node-note').getAttribute('placeholder') === 'Append user note', 'English language must restore placeholder copy');
check(el('tree-query').getAttribute('placeholder') === 'Filter by label, ID, role, state' && el('tree-provenance').getAttribute('aria-label') === 'Filter by provenance', 'English language must restore structure filter copy');
check(el('frame-overlay').getAttribute('aria-label') === 'Frozen frame overlay; click overlapping targets to cycle selection', 'English language must restore frozen frame overlay copy');
check(el('context-sort').getAttribute('aria-label') === 'Sort context results', 'English language must restore context sort copy');
check(el('model-auto-update').getAttribute('aria-label') === 'Allow model auto-updates', 'English language must restore model auto-update copy');
check(context.translateDynamicMessage('Saved revision 2: 4 asset(s)').startsWith('已保存版本 2'), 'dynamic success status must localize to Chinese');
check(context.translateDynamicMessage('Save rejected: disk full') === '保存被拒绝：disk full', 'dynamic rejection prefix must localize while preserving technical detail');
check(context.translateDynamicMessage('Revision 2 · current') === '版本 2 · 当前', 'dynamic revision options must localize to Chinese');
check(context.translateDynamicMessage('Showing 1/5 target(s) and 1/2 unknown region(s).') === '显示 1/5 个目标与 1/2 个未知区域。', 'structure filter counts must localize to Chinese');
check(context.translateDynamicMessage('Selected ax:save via overlay (1/2 overlapping).') === '已通过叠加层选择 ax:save（重叠 1/2）。', 'overlay selection status must localize to Chinese');
check(context.translateDynamicMessage('Local ModelOps status: active none; canary none; candidates none; releases 0; cloud inference off; training off.') === '本地 ModelOps 状态：当前模型 无；灰度模型 无；候选模型 无；发布 0；云端推理 关闭；训练 关闭。', 'model control status must localize to Chinese');
context.applyLanguage('en');
check(el('import-candidates').disabled === true, 'model proposal import must wait for an opened project');
check(el('generate-model-candidates').disabled === true, 'local model generation must wait for an opened project');
check(el('autostart').checked === true && el('autostart').disabled === false, 'persisted autostart state must load into the checkbox');
check(el('autostart-note').textContent === 'Enabled for this login account.', 'persisted autostart note must match enabled state');
el('autostart').checked = false;
await el('autostart').trigger('change');
check(lastCall('set_autostart_enabled').args.enabled === false && el('autostart').checked === false, 'disabling autostart must persist false');
check(el('autostart-note').textContent === 'Off. Supernova will not start at login.', 'disabled autostart note must render');
autostartError = 'login item locked';
el('autostart').checked = true;
await el('autostart').trigger('change');
check(el('autostart').checked === false && el('autostart').disabled === false, 'failed autostart change must restore prior value and re-enable');
check(el('autostart-note').textContent === 'Autostart change failed: Error: login item locked', 'failed autostart change must render error');
autostartError = '';
el('autostart').checked = true;
await el('autostart').trigger('change');
check(el('autostart').checked === true && el('autostart-note').textContent === 'Enabled for this login account.', 'successful autostart enable must render persisted state');

check(el('model-auto-update').checked === true && el('model-auto-update').disabled === false, 'local ModelOps status must load the default auto-update preference');
check(el('modelops-status').textContent === 'Local ModelOps status: active none; canary none; candidates none; releases 0; cloud inference off; training off.', 'local ModelOps status must render real empty deterministic state');
check(el('model-update-status').textContent === 'Model auto-updates allowed. Cloud inference remains off until separately authorized.', 'enabled model auto-update must render its cloud-off note');
el('model-auto-update').checked = false;
await el('model-auto-update').trigger('change');
check(lastCall('set_model_auto_update').args.enabled === false && el('model-auto-update').checked === false && el('model-auto-update').disabled === false, 'disabling model auto-update must persist false and re-enable');
check(el('model-update-status').textContent === 'Model auto-updates disabled. Existing local models remain usable.', 'disabled model auto-update must render its local fallback note');
modelAutoUpdateError = 'preference directory is read-only';
el('model-auto-update').checked = true;
await el('model-auto-update').trigger('change');
check(el('model-auto-update').checked === false && el('model-auto-update').disabled === false, 'failed model auto-update change must restore previous value');
check(el('model-update-status').textContent === 'Model auto-update change failed: Error: preference directory is read-only', 'failed model auto-update change must show explicit error');
modelAutoUpdateError = '';
modelAutoUpdate = false;
modelPreferenceWarning = 'model preference JSON is invalid: expected value';
await context.loadModelOpsStatus();
check(el('model-auto-update').checked === false && el('model-auto-update').disabled === false, 'corrupt model preference must fail closed and allow repair');
check(el('model-update-status').textContent === 'Model preference warning: model preference JSON is invalid: expected value. Auto-updates are disabled.', 'corrupt model preference must show warning');
el('model-auto-update').checked = true;
await el('model-auto-update').trigger('change');
check(el('model-auto-update').checked === true && modelPreferenceWarning === '' && el('model-update-status').textContent.includes('Cloud inference remains off'), 'successful model preference repair must clear warning');
modelOpsError = 'model ops lock poisoned';
await context.loadModelOpsStatus();
check(el('model-auto-update').disabled === true && el('modelops-status').textContent === '' && el('model-update-status').textContent === 'ModelOps status unavailable: Error: model ops lock poisoned', 'failed ModelOps status read must disable control and show error');
modelOpsError = '';
await context.loadModelOpsStatus();
check(el('model-auto-update').disabled === false && el('model-auto-update').checked === true, 'successful ModelOps status reload must restore controls');

el('project-dir').value = '/existing/project';
await el('browse-project-dir').trigger('click');
check(lastCall('pick_native_path').args.kind === 'directory' && lastCall('pick_native_path').args.title === 'Select Supernova project directory', 'project browse must request a native directory dialog');
check(el('project-dir').value === '/existing/project' && el('project-status').textContent.includes('existing path kept'), 'canceled project browse must preserve the input path');
pickedNativePath = '/selected/project';
await el('browse-project-dir').trigger('click');
check(el('project-dir').value === '/selected/project' && el('project-status').textContent.includes('Selected directory: /selected/project'), 'project browse must fill the selected directory');
nativePickerError = 'dialog unavailable';
await el('browse-project-dir').trigger('click');
check(el('project-dir').value === '/selected/project' && el('project-status').textContent.includes('Path picker unavailable: Error: dialog unavailable'), 'native picker error must preserve path and render error');
nativePickerError = '';

el('import-bundle-dir').value = '/existing/bundle';
pickedNativePath = null;
await el('browse-bundle-dir').trigger('click');
check(el('import-bundle-dir').value === '/existing/bundle', 'canceled bundle browse must preserve the input path');
pickedNativePath = '/selected/bundle';
await el('browse-bundle-dir').trigger('click');
check(el('import-bundle-dir').value === '/selected/bundle' && lastCall('pick_native_path').args.kind === 'directory', 'bundle browse must fill the selected directory');

el('candidate-file').value = '/existing/candidates.json';
pickedNativePath = null;
await el('browse-candidate-file').trigger('click');
check(el('candidate-file').value === '/existing/candidates.json' && el('candidate-status').textContent.includes('existing path kept'), 'canceled candidate browse must preserve the JSON path');
pickedNativePath = '/selected/candidates.json';
await el('browse-candidate-file').trigger('click');
check(el('candidate-file').value === '/selected/candidates.json' && lastCall('pick_native_path').args.kind === 'json_file', 'candidate browse must request a JSON file and fill its path');

el('export-output').value = '/existing/export';
pickedNativePath = null;
await el('browse-export-output').trigger('click');
check(el('export-output').value === '/existing/export' && el('export-status').textContent.includes('existing path kept'), 'canceled export browse must preserve the output path');
pickedNativePath = '/selected/export';
await el('browse-export-output').trigger('click');
check(el('export-output').value === '/selected/export' && el('export-status').textContent.includes('Selected directory: /selected/export'), 'export browse must fill the selected directory');
check(commandCount('save_project') === 0 && commandCount('open_project') === 0 && commandCount('import_project_bundle') === 0 && commandCount('import_candidate_proposals') === 0 && commandCount('export_project_bundle') === 0, 'path browsing must never execute project operations');
check(el('context-panel').hidden === false && el('project-replay').hidden === true, 'context directory search must be available without an opened project');
el('context-root').value = '/local/context';
el('context-query').value = 'save';
await el('search-context').trigger('click');
check(lastCall('search_context_directory').args.contextRoot === '/local/context' && el('context-results').children.length === 1, 'standalone context search must query local index before project open');

el('release-manifest').value = '/existing/release.json';
pickedNativePath = null;
await el('browse-release-manifest').trigger('click');
check(el('release-manifest').value === '/existing/release.json', 'canceled release manifest browse must preserve the input');
pickedNativePath = '/selected/release.json';
await el('browse-release-manifest').trigger('click');
check(el('release-manifest').value === '/selected/release.json' && lastCall('pick_native_path').args.kind === 'json_file', 'release manifest browse must select a JSON manifest');
el('release-public-key').value = '/existing/public.pem';
pickedNativePath = null;
await el('browse-release-public-key').trigger('click');
check(el('release-public-key').value === '/existing/public.pem', 'canceled public key browse must preserve the input');
pickedNativePath = '/selected/public.pem';
await el('browse-release-public-key').trigger('click');
check(el('release-public-key').value === '/selected/public.pem' && lastCall('pick_native_path').args.kind === 'public_key_file', 'release public key browse must select a PEM key');
check(el('release-verification-status').textContent.includes('Selected public key: /selected/public.pem'), 'public key browse must render its kind');
el('release-artifact').value = '/existing/Supernova.zip';
pickedNativePath = null;
await el('browse-release-artifact').trigger('click');
check(el('release-artifact').value === '/existing/Supernova.zip', 'canceled artifact browse must preserve the input');
pickedNativePath = '/selected/Supernova.zip';
await el('browse-release-artifact').trigger('click');
check(el('release-artifact').value === '/selected/Supernova.zip' && lastCall('pick_native_path').args.kind === 'artifact_file', 'release artifact browse must select an artifact');
check(el('release-verification-status').textContent.includes('Selected artifact: /selected/Supernova.zip'), 'artifact browse must render its kind');

el('release-artifact').value = '';
await el('verify-release-update').trigger('click');
check(commandCount('verify_release_update') === 0 && el('release-verification-status').textContent.includes('Enter release manifest, public key, and artifact paths'), 'blank release paths must not invoke verification');
el('release-artifact').value = '/selected/Supernova.zip';
await el('verify-release-update').trigger('click');
check(lastCall('verify_release_update').args.manifestPath === '/selected/release.json' && lastCall('verify_release_update').args.publicKeyPath === '/selected/public.pem' && lastCall('verify_release_update').args.artifactPath === '/selected/Supernova.zip', 'release verification must pass all three paths');
check(el('release-verification-status').textContent.includes('Verified Supernova 0.1.0-alpha.3 for macos-arm64 (internal); update 0.1.0-alpha.3 is newer than current 0.1.0-alpha.2.'), 'newer verified release must render availability');
check(el('release-verification-status').textContent.includes(`Artifact 123 bytes · SHA-256 ${'a'.repeat(64)} · key sha256:${'b'.repeat(64)}`), 'verified release must render artifact digest and key id');
releaseVerificationAvailable = false;
await el('verify-release-update').trigger('click');
check(el('release-verification-status').textContent.includes('no newer version is available for current 0.1.0-alpha.2'), 'older verified release must not offer an update');
releaseVerificationError = 'release manifest signature is invalid';
await el('verify-release-update').trigger('click');
check(el('release-verification-status').textContent.includes('Release verification rejected: Error: release manifest signature is invalid'), 'rejected release must render the verifier error');
check(el('verify-release-update').disabled === false, 'rejected release must re-enable verification');
releaseVerificationError = '';
releaseVerificationAvailable = true;
await el('stage-release-update').trigger('click');
check(commandCount('stage_verified_release') === 0 && el('release-state-status').textContent.includes('Enter release manifest, public key, artifact, and state directory paths before staging.'), 'blank release state directory must not invoke staging');
pickedNativePath = '/selected/release-state';
await el('browse-release-state').trigger('click');
check(el('release-state-dir').value === '/selected/release-state' && lastCall('pick_native_path').args.kind === 'directory', 'release state browse must select a directory');
await el('stage-release-update').trigger('click');
check(lastCall('stage_verified_release').args.stateDir === '/selected/release-state' && lastCall('stage_verified_release').args.manifestPath === '/selected/release.json', 'release stage must pass manifest and state directory');
check(lastCall('stage_verified_release').args.publicKeyPath === '/selected/public.pem' && lastCall('stage_verified_release').args.artifactPath === '/selected/Supernova.zip', 'release stage must pass verified public key and artifact');
check(el('release-state-status').textContent.includes(`Staged verified release 0.1.0-alpha.3; previous none; active SHA-256 ${'a'.repeat(64)}.`), 'release stage result must render active and previous');
releaseStageError = 'release version must increase';
await el('stage-release-update').trigger('click');
check(el('release-state-status').textContent.includes('Release stage rejected: Error: release version must increase') && el('stage-release-update').disabled === false, 'release stage failure must render and re-enable');
releaseStageError = '';
await el('rollback-release-update').trigger('click');
check(lastCall('rollback_staged_release').args.stateDir === '/selected/release-state' && el('release-state-status').textContent.includes('Rolled back to 0.1.0-alpha.3; previous 0.1.0-alpha.4; history 3 entries.'), 'release rollback must render active previous and history');
releaseRollbackError = 'stored release artifact is corrupt';
await el('rollback-release-update').trigger('click');
check(el('release-state-status').textContent.includes('Release rollback rejected: Error: stored release artifact is corrupt') && el('rollback-release-update').disabled === false, 'release rollback failure must render and re-enable');
releaseRollbackError = '';
await el('status-release-update').trigger('click');
check(lastCall('get_staged_release_status').args.stateDir === '/selected/release-state' && el('release-state-status').textContent.includes('Release state active 0.1.0-alpha.4; previous 0.1.0-alpha.3; history 2 entries.'), 'release status must render active previous and history');
releaseStatusError = 'no release state is staged';
await el('status-release-update').trigger('click');
check(el('release-state-status').textContent.includes('Release state rejected: Error: no release state is staged') && el('status-release-update').disabled === false, 'release status failure must render and re-enable');
releaseStatusError = '';
el('project-dir').value = '';
el('import-bundle-dir').value = '';
el('candidate-file').value = '';
el('export-output').value = '';

await el('freeze').trigger('click');
check(el('freeze-result').textContent.includes('Frozen ev_test'), 'freeze result must render');
check(el('node-list').children.length === 1, 'observed node list must render');
await new Promise(resolve => setTimeout(resolve, 0));
const overlayContext = el('frame-overlay').getContext('2d');
check(lastCall('get_primary_frame_preview') && el('frame-overlay').width === 100 && el('frame-overlay').height === 50, 'freeze must load and size the primary frame overlay preview');
check(overlayContext.operations.some(operation => operation.type === 'drawImage'), 'frame overlay must draw the frozen frame bitmap');
const initialOverlayStrokes = overlayContext.operations.filter(operation => operation.type === 'strokeRect');
check(initialOverlayStrokes.length === 1 && initialOverlayStrokes[0].args.join(',') === '10,10,20,10', 'frame overlay must draw normalized target bounds');
check(el('mask-editor').hidden === false, 'freeze must reveal derived mask editor');
check(el('mask-select').value === 'assets/masks/test.png', 'mask selector must select available derived mask');
check(el('mask-canvas').width === 2 && el('mask-canvas').height === 2, 'mask preview must size canvas to mask');
check(lastCall('get_mask_preview').args.maskRef === 'assets/masks/test.png', 'mask preview must request selected mask');
el('mask-alpha').value = '255';
el('mask-radius').value = '1';
await el('mask-canvas').trigger('pointerdown', { clientX: 5, clientY: 5, pointerId: 1 });
el('mask-canvas').trigger('pointerup').catch(() => {});
await new Promise(resolve => setTimeout(resolve, 0));
check(lastCall('paint_mask_alpha').args.x === 1 && lastCall('paint_mask_alpha').args.y === 1, 'canvas pointer must map to mask pixel');
check(lastCall('paint_mask_alpha').args.radius === 1 && lastCall('paint_mask_alpha').args.alpha === 255, 'canvas paint must pass brush radius and alpha');
check(el('mask-status').textContent.includes('painted alpha 255 at (1, 1)'), 'canvas paint result must render');

el('geom-x-min').value = '0.2';
el('geom-y-min').value = '0.25';
el('geom-x-max').value = '0.75';
el('geom-y-max').value = '0.8';
await el('geometry-apply').trigger('click');
check(lastCall('set_structure_node_geometry').args.targetId === 'ax:save', 'geometry edit must target selected node');
check(lastCall('set_structure_node_geometry').args.xMin === 0.2 && lastCall('set_structure_node_geometry').args.yMax === 0.8, 'geometry edit must pass normalized bounds');
check(el('node-list').children[0].children[1].textContent.includes('bbox 20%, 25%, 75%, 80%'), 'geometry edit must refresh rendered bbox');
check(el('rename-status').textContent.includes('Updated normalized geometry for ax:save'), 'geometry edit result must render');

editorStructure = {
  ...structureView,
  nodes: [
    { ...node('Save'), targetId: 'ax:save', parentId: null, bbox: [0.1, 0.1, 0.2, 0.2] },
    { ...node('Options'), targetId: 'ax:options', parentId: 'ax:save', bbox: [0.1, 0.2, 0.3, 0.3] },
    { ...node('Export'), targetId: 'ax:export', parentId: 'ax:options', bbox: [0.1, 0.3, 0.4, 0.4] },
    { ...node('Cancel'), targetId: 'ax:cancel', parentId: null, bbox: [0.7, 0.1, 0.9, 0.2] },
  ],
  derivedNodes: [
    { ...node('Grouped save', 'user_provided'), targetId: 'merged:group', parentId: 'ax:save', role: 'group', bbox: [0.1, 0.1, 0.5, 0.5] },
  ],
};
await context.loadStructure();
await new Promise(resolve => setTimeout(resolve, 0));
const structureReads = commandCount('get_latest_structure');
const rowTitles = () => el('node-list').children.map(row => row.children[0].textContent);
check(el('node-list').children.length === 5, 'hierarchy must render observed and derived nodes depth-first');
check(rowTitles().join('|') === 'Save|Options|Export|Grouped save|Cancel', 'tree order must follow parent-child hierarchy before roots');
check(el('node-list').children[2].style.paddingLeft === '46px', 'nested node indentation must follow depth');
await el('frame-overlay').trigger('pointerdown', { clientX: 1.5, clientY: 1.5 });
check(el('rename-target').value === 'ax:save' && el('overlay-status').textContent === 'Selected ax:save via overlay (1/2 overlapping).', 'overlay click must select the smallest overlapping target first');
await el('frame-overlay').trigger('pointerdown', { clientX: 1.5, clientY: 1.5 });
check(el('rename-target').value === 'merged:group' && el('geom-x-max').value === 0.5, 'repeated overlay click must penetrate to the next overlapping target');
check(el('overlay-status').textContent === 'Selected merged:group via overlay (2/2 overlapping).', 'overlay cycle must report the selected overlap index');
await el('frame-overlay').trigger('pointerdown', { clientX: 1.5, clientY: 1.5 });
check(el('rename-target').value === 'ax:save' && el('overlay-status').textContent.includes('(1/2 overlapping)'), 'overlay overlap cycle must wrap to the first target');
check(commandCount('get_latest_structure') === structureReads, 'overlay selection must stay view-only without backend reload');
await el('frame-overlay').trigger('pointerdown', { clientX: 9.5, clientY: 9.5 });
check(el('overlay-status').textContent === 'No target at overlay point.' && el('rename-target').value === 'ax:save', 'overlay click outside targets must not clear the selected editor target');
await el('node-list').children[0].children[2].children[0].trigger('click');
check(rowTitles().join('|') === 'Save|Cancel', 'collapsing a node must hide its entire subtree');
check(commandCount('get_latest_structure') === structureReads, 'expand/collapse must stay view-only without backend reload');
check(el('node-list').children[0].children[2].children[0]['aria-expanded'] === 'false', 'collapsed toggle must expose aria-expanded false');
await el('node-list').children[0].children[2].children[0].trigger('click');
check(el('node-list').children.length === 5, 'expanding a node must restore its subtree');
await el('node-list').children[1].children[2].children[0].trigger('click');
check(rowTitles().join('|') === 'Save|Options|Grouped save|Cancel', 'child-level collapse must hide only that child subtree');
await el('node-list').children[1].children[2].children[0].trigger('click');
check(el('node-list').children.length === 5, 'child-level expand must restore the grandchild');
await el('node-list').children[2].children[2].children[0].trigger('click');
check(el('rename-target').value === 'ax:export', 'selecting a tree row must choose that target editor');
check(el('geom-x-min').value === 0.1 && el('geom-y-max').value === 0.4, 'selecting a tree row must populate geometry fields');
check(el('node-list').children[2].className.includes('selected'), 'selected tree row must be visually marked');
check(commandCount('get_latest_structure') === structureReads, 'node selection must stay view-only without backend reload');
const saveMergeCheck = el('node-list').children[0].children[2].children[2].children[0];
const cancelMergeCheck = el('node-list').children[4].children[2].children[1].children[0];
saveMergeCheck.checked = true;
await saveMergeCheck.trigger('change');
cancelMergeCheck.checked = true;
await cancelMergeCheck.trigger('change');
check(el('merge-targets').value === 'ax:save, ax:cancel', 'merge checkboxes must populate targets in tree order');
saveMergeCheck.checked = false;
await saveMergeCheck.trigger('change');
check(el('merge-targets').value === 'ax:cancel', 'unchecking a merge target must remove it');
saveMergeCheck.checked = true;
await saveMergeCheck.trigger('change');
el('merge-result').value = 'merged:top';
el('merge-label').value = 'Merged top';
await el('merge-apply').trigger('click');
check(lastCall('merge_structure_nodes').args.targetIds.join('|') === 'ax:save|ax:cancel', 'merge action must submit checked targets');
check(lastCall('merge_structure_nodes').args.resultingId === 'merged:top', 'merge action must submit the result ID');
check(el('merge-targets').value === '', 'merged targets must leave the checked set');
check(rowTitles().includes('Merged top'), 'merged derived group must render after refresh');
editorStructure = structureView;
await context.loadStructure();

editorStructure = {
  ...structureView,
  nodes: [
    { ...node('Save', 'observed'), targetId: 'ax:save', parentId: null, role: 'button', state: 'enabled' },
    { ...node('Options', 'inferred'), targetId: 'ax:options', parentId: 'ax:save', role: 'menu', state: null },
    { ...node('Export', 'generated'), targetId: 'ax:export', parentId: 'ax:options', role: 'menuitem', state: 'visible' },
    { ...node('Cancel', 'observed'), targetId: 'ax:cancel', parentId: null, role: 'button', state: 'disabled' },
  ],
  derivedNodes: [
    { ...node('Grouped save', 'user_provided'), targetId: 'merged:group', parentId: 'ax:save', role: 'group', state: null, bbox: [0.1, 0.1, 0.5, 0.5] },
  ],
  unknowns: [
    { unknownId: 'unknown-occluded', bbox: [0.1, 0.1, 0.2, 0.2], reason: 'occluded', relatedTargetIds: ['ax:save'], provenance: 'unknown', maskRef: 'assets/masks/u1.png' },
    { unknownId: 'unknown-inaccessible', bbox: [0.3, 0.3, 0.4, 0.4], reason: 'inaccessible', relatedTargetIds: ['ax:cancel'], provenance: 'unknown', maskRef: 'assets/masks/u2.png' },
  ],
};
await context.loadStructure();
await new Promise(resolve => setTimeout(resolve, 0));
const filterReads = commandCount('get_latest_structure');
const unknownTitles = () => el('unknown-list').children.map(row => row.children[0].textContent);
const filterStatus = () => el('tree-filter-status').textContent;
check(el('node-list').children.length === 5 && unknownTitles().length === 2, 'filter fixture must show every target and unknown region by default');
check(filterStatus() === 'Showing 5/5 target(s) and 2/2 unknown region(s).', 'unfiltered structure must report full target and unknown counts');
overlayContext.operations.length = 0;
el('tree-query').value = 'CANCEL';
await el('tree-query').trigger('input');
check(rowTitles().join('|') === 'Cancel' && unknownTitles().join('|') === 'Unknown: inaccessible', 'label and related-target query must filter targets and unknown regions');
const cancelOverlayLabels = overlayContext.operations.filter(operation => operation.type === 'fillText').map(operation => operation.args[0]);
check(cancelOverlayLabels.join('|') === 'Cancel|Unknown: inaccessible', 'filtered structure must redraw only matching target and unknown boxes');
check(filterStatus() === 'Showing 1/5 target(s) and 1/2 unknown region(s).', 'label filter must report narrowed counts');
el('tree-query').value = 'VISIBLE';
await el('tree-query').trigger('input');
check(rowTitles().join('|') === 'Export' && unknownTitles().length === 0, 'state query must be case-insensitive and hide nonmatching unknowns');
el('tree-query').value = 'menu';
await el('tree-query').trigger('input');
check(rowTitles().join('|') === 'Options|Export', 'role query must match role prefixes across hierarchy');
el('tree-query').value = ' AX:OPT ';
await el('tree-query').trigger('input');
check(rowTitles().join('|') === 'Options', 'target ID query must trim whitespace and match case-insensitively');
el('tree-query').value = '';
el('tree-provenance').value = 'inferred';
await el('tree-provenance').trigger('change');
check(rowTitles().join('|') === 'Options' && unknownTitles().length === 0, 'provenance filter must isolate inferred targets');
el('tree-provenance').value = 'unknown';
await el('tree-provenance').trigger('change');
check(el('node-list').children.length === 0 && unknownTitles().length === 2, 'unknown provenance filter must isolate unknown regions');
el('tree-provenance').value = 'all';
overlayContext.operations.length = 0;
el('tree-query').value = 'OCCLUDED';
el('tree-unknown-only').checked = true;
await el('tree-unknown-only').trigger('change');
check(el('node-list').children.length === 0 && unknownTitles().join('|') === 'Unknown: occluded', 'unknown-only filter must hide targets and match unknown reason');
const unknownOverlayLabels = overlayContext.operations.filter(operation => operation.type === 'fillText').map(operation => operation.args[0]);
check(unknownOverlayLabels.join('|') === 'Unknown: occluded', 'unknown-only filter must redraw only matching unknown boxes');
check(filterStatus() === 'Showing 0/5 target(s) and 1/2 unknown region(s).', 'unknown-only filter must report hidden target count');
el('tree-query').value = '';
el('tree-provenance').value = 'all';
el('tree-unknown-only').checked = false;
await el('tree-query').trigger('input');
check(el('node-list').children.length === 5 && unknownTitles().length === 2, 'clearing filters must restore every target and unknown region');
check(commandCount('get_latest_structure') === filterReads, 'structure filters must stay view-only without backend reload');
el('tree-query').value = 'save';
el('tree-provenance').value = 'observed';
el('tree-unknown-only').checked = true;
await el('clear').trigger('click');
check(el('tree-query').value === '' && el('tree-provenance').value === 'all' && el('tree-unknown-only').checked === false, 'clearing capture must reset structure filters');
check(el('tree-filter-status').textContent === '' && el('node-list').children.length === 0 && el('unknown-list').children.length === 0, 'clearing capture must clear filtered structure output');
check(el('frame-overlay').width === 1 && el('frame-overlay').height === 1 && el('overlay-status').textContent === '', 'clearing capture must clear the frame overlay and status');
await el('frame-overlay').trigger('pointerdown', { clientX: 1.5, clientY: 1.5 });
check(el('overlay-status').textContent === 'Overlay preview is not ready.', 'cleared overlay must reject selection until the next preview loads');
overlayPreviewError = 'frame PNG encoding failed';
editorStructure = structureView;
await context.loadStructure();
await new Promise(resolve => setTimeout(resolve, 0));
check(el('frame-overlay').width === 1 && el('frame-overlay').height === 1, 'overlay error must clear stale canvas dimensions');
check(el('overlay-status').textContent === 'Overlay preview unavailable: Error: frame PNG encoding failed', 'overlay error must render explicitly without breaking the tree');
overlayPreviewError = '';
await context.loadStructure();
await new Promise(resolve => setTimeout(resolve, 0));
check(el('frame-overlay').width === 100 && el('frame-overlay').height === 50 && el('overlay-status').textContent === '', 'successful overlay reload must restore preview and clear previous error');

await el('save-project').trigger('click');
check(commandCount('save_project') === 0, 'blank save directory must not invoke backend');
el('project-dir').value = '/tmp/project';
await el('save-project').trigger('click');
check(lastCall('save_project').args.projectDir === '/tmp/project', 'save project directory must pass through');
check(el('project-status').textContent.includes('Saved revision 1'), 'save result must render');

await el('open-project').trigger('click');
check(el('project-replay').hidden === false, 'opened replay must become visible');
check(el('project-revision').children.length === 2, 'revision selector must list stored revisions');
check(el('restore-project-revision').disabled === true, 'current revision must not offer redundant restore');
check(el('project-evidence').children.length === 2, 'evidence selector must list all stored evidence');
check(el('project-version').children.length === 2, 'version selector must list stored versions');
check(el('set-current-version').disabled === true, 'stored current version must not offer a redundant switch');
check(el('project-contract-list').children.length === 0, 'contract list must initially be empty');
check(el('export-bundle').disabled === true, 'export must be disabled without an approved contract');
check(el('import-candidates').disabled === false, 'opened project must enable model proposal import');
check(el('generate-model-candidates').disabled === false, 'opened project must enable local model generation');

el('project-revision').value = '1';
await el('project-revision').trigger('change');
check(el('restore-project-revision').disabled === false, 'older revision must be restorable');
await el('restore-project-revision').trigger('click');
check(lastCall('restore_project_revision').args.revision === 1, 'restore must pass selected revision');
check(el('project-revision').children.length === 3, 'restore must refresh revision list');
check(el('project-revision').value === '5', 'restore must select new current revision');
check(el('project-status').textContent.includes('Restored revision 1 as revision 5'), 'restore result must render');
check(el('verify-project-history').disabled === false, 'opened project must enable history verification');
await el('verify-project-history').trigger('click');
check(lastCall('verify_project_history').args.projectDir === '/tmp/project', 'history verification must target opened project');
check(el('project-history-status').textContent.includes('Verified 3 revision(s) through latest 5'), 'history verification result must render');
check(el('verify-project-history').disabled === false, 'history verification button must remain usable');
await el('generate-candidates').trigger('click');
check(lastCall('generate_project_candidates').args.evidenceId === 'ev_test', 'candidate generation must target selected evidence');
check(lastCall('generate_project_candidates').args.versionId === 'v2', 'candidate generation must target selected version');
check(el('candidate-list').children.length === 1, 'generated candidates must render separately');
check(el('candidate-status').textContent.includes('Generated 1 inferred candidate(s)'), 'candidate generation result must render');
const candidateItem = el('candidate-list').children[0];
const acceptCandidate = candidateItem.children[2].children[0];
await acceptCandidate.trigger('click');
await new Promise(resolve => setTimeout(resolve, 0));
check(lastCall('review_project_candidate').args.decision === 'accepted', 'candidate accept must pass decision');
check(el('candidate-list').children[0].children[1].textContent.includes('accepted'), 'candidate review must refresh state');

await el('generate-model-candidates').trigger('click');
check(lastCall('generate_model_candidates').args.evidenceId === 'ev_test' && lastCall('generate_model_candidates').args.versionId === 'v2', 'model generation must target selected evidence and version');
check(el('candidate-status').textContent.includes('Generated 1 Vision OCR candidate(s) in revision 11; inferred provenance only.'), 'model generation must render inferred-only status');
check(el('project-status').textContent.includes('Saved local model candidates in revision 11.'), 'model generation must report saved revision');
check(el('candidate-list').children[0].children[1].textContent.includes('ocr_text') && el('candidate-list').children[0].children[1].textContent.includes('inferred') && el('candidate-list').children[0].children[1].textContent.includes('pending'), 'model output must render as pending inferred OCR candidate');
modelCandidateError = 'local Vision OCR found no text candidates';
await el('generate-model-candidates').trigger('click');
check(el('candidate-status').textContent.includes('Model candidate generation rejected: Error: local Vision OCR found no text candidates'), 'model generation failure must render explicit error');
check(el('generate-model-candidates').disabled === false, 'model generation failure must re-enable retry');
modelCandidateError = '';

await el('import-candidates').trigger('click');
check(commandCount('import_candidate_proposals') === 0, 'blank proposal path must not invoke backend');
check(el('candidate-status').textContent.includes('Enter a candidate proposals JSON file path.'), 'blank proposal path must show validation');
el('candidate-file').value = '/tmp/candidates.json';
await el('import-candidates').trigger('click');
check(lastCall('import_candidate_proposals').args.projectDir === '/tmp/project', 'model proposal import must target opened project');
check(lastCall('import_candidate_proposals').args.proposalsPath === '/tmp/candidates.json', 'model proposal import must pass selected JSON path');
check(lastCall('import_candidate_proposals').args.evidenceId === 'ev_test', 'model proposal import must target selected evidence');
check(lastCall('import_candidate_proposals').args.versionId === 'v2', 'model proposal import must target selected version');
check(el('candidate-list').children.length === 2, 'imported model proposals must render in the candidate list');
check(el('candidate-list').children[0].children[1].textContent.includes('generated') && el('candidate-list').children[0].children[1].textContent.includes('pending'), 'imported proposals must keep provenance and pending state visible');
check(el('candidate-status').textContent.includes('Imported model candidate proposals (2 total candidate(s)) in revision 9.'), 'model proposal import result must render');
check(el('project-status').textContent.includes('Saved imported model candidates in revision 9.'), 'model proposal import must report saved revision');
importProposalError = 'candidate node id is duplicated: model:candidate:save';
await el('import-candidates').trigger('click');
check(el('candidate-status').textContent.includes('Candidate proposal import rejected:') && el('candidate-status').textContent.includes('duplicated'), 'rejected model proposals must render explicit backend error');
check(el('import-candidates').disabled === false, 'rejected model proposal import must re-enable retry');
importProposalError = '';

el('project-evidence').value = 'ev_old';
await el('project-evidence').trigger('change');
check(lastCall('replay_project_version').args.evidenceId === 'ev_old', 'evidence change must replay selected evidence');
check(lastCall('replay_project_version').args.versionId === '', 'evidence change must use stored current version');
check(el('project-summary').textContent.includes('evidence ev_old'), 'selected evidence must render');
el('project-evidence').value = 'ev_test';
await el('project-evidence').trigger('change');

el('project-version').value = 'v1';
await el('project-version').trigger('change');
check(lastCall('replay_project_version').args.evidenceId === 'ev_test', 'version change must keep selected evidence');
check(lastCall('replay_project_version').args.versionId === 'v1', 'version change must replay selected version');
check(el('set-current-version').disabled === false, 'older selected version must be promotable');
check(el('project-node-list').children[0].children[0].textContent === 'Persist', 'version replay must render corrected label');

await el('set-current-version').trigger('click');
check(lastCall('set_current_project_version').args.evidenceId === 'ev_test', 'current version switch must target selected evidence');
check(lastCall('set_current_project_version').args.versionId === 'v1', 'current version switch must target selected version');
check(el('set-current-version').disabled === true, 'switched current version must disable repeat switch');
check(el('project-status').textContent.includes('Set v1 as the current version'), 'current version switch result must render');
check(el('project-version-status').value === 'draft', 'version status control must reflect selected version');
check(el('set-version-status').disabled === true, 'unchanged version status must disable submit');
el('project-version-status').value = 'accepted';
await el('project-version-status').trigger('change');
check(el('set-version-status').disabled === false, 'changed version status must enable submit');
await el('set-version-status').trigger('click');
check(lastCall('set_project_version_status').args.evidenceId === 'ev_test', 'status update must target selected evidence');
check(lastCall('set_project_version_status').args.versionId === 'v1', 'status update must target selected version');
check(lastCall('set_project_version_status').args.status === 'accepted', 'status update must pass selected status');
check(el('project-status').textContent.includes('Set v1 status to accepted'), 'status update result must render');
check(el('set-version-status').disabled === true, 'persisted status update must disable repeat submit');
await el('load-project-editor').trigger('click');
check(lastCall('load_project_into_editor').args.evidenceId === 'ev_test', 'editor load must target selected evidence');
check(lastCall('load_project_into_editor').args.versionId === 'v1', 'editor load must target selected version');
check(el('freeze-result').textContent.includes('Editing saved ev_test version v1'), 'editor load must report in-memory target');
check(el('project-status').textContent.includes('Loaded v1 into the in-memory editor'), 'editor load result must render');
check(el('node-list').children[0].children[0].textContent === 'Persist', 'editor load must refresh corrected structure view');

el('compare-left').value = 'v1';
el('compare-right').value = 'v2';
await el('compare-versions').trigger('click');
check(lastCall('compare_project_versions').args.evidenceId === 'ev_test', 'comparison must use selected evidence');
check(el('project-compare-status').textContent.includes('changed targets ax:save'), 'version comparison must render');

el('contract-id').value = 'task_save';
el('contract-goal').value = '';
await el('contract-preview').trigger('click');
check(el('contract-status').textContent.includes('requires clarification: MissingGoal'), 'incomplete draft must show clarification');
el('contract-goal').value = 'Activate Save';
el('contract-operation').value = 'activate';
el('contract-forbidden').value = 'Do not submit payment';
el('contract-expected').value = 'enabled';
await el('contract-preview').trigger('click');
check(el('contract-status').textContent.includes('ready for approval'), 'complete draft must be ready');
await el('contract-save-draft').trigger('click');
check(lastCall('save_project_contract_draft').args.taskId === 'task_save', 'draft save must pass task id');
check(lastCall('save_project_contract_draft').args.versionId === 'v1', 'draft save must target selected version');
check(el('contract-status').textContent.includes('Saved draft task_save'), 'draft save result must render');
check(el('project-contract-list').children.length === 1, 'saved draft must appear in contract list');
check(el('export-bundle').disabled === true, 'saved unapproved draft must keep export disabled');
await el('contract-approve').trigger('click');
check(lastCall('approve_project_contract').args.approvedBy === 'local_user', 'approval identity must pass through');
check(lastCall('approve_project_contract').args.evidenceId === 'ev_test', 'approval must target selected evidence');
check(el('project-contract-list').children.length === 1, 'approved contract must appear in replay');
check(el('export-bundle').disabled === false, 'approved contract must enable export');
check(el('context-panel').hidden === false && el('publish-context').disabled === false, 'approved contract must enable local context publishing');
el('context-root').value = '';
await el('publish-context').trigger('click');
check(commandCount('publish_project_context') === 0 && el('context-status').textContent.includes('Enter a local context directory before publishing.'), 'blank context directory must not invoke publish');
pickedNativePath = '/selected/context';
await el('browse-context-root').trigger('click');
check(el('context-root').value === '/selected/context' && lastCall('pick_native_path').args.kind === 'directory', 'context browse must select a directory');
await el('publish-context').trigger('click');
check(lastCall('publish_project_context').args.projectDir === '/tmp/project' && lastCall('publish_project_context').args.contextRoot === '/selected/context', 'context publish must target project and context directories');
check(lastCall('publish_project_context').args.evidenceId === 'ev_test' && lastCall('publish_project_context').args.taskId === 'task_save', 'context publish must target selected evidence and approved task');
check(el('context-status').textContent.includes('Published task_save (ev_test) to /selected/context/.supernova/tasks/task_save.'), 'context publish result must render bundle path');
check(el('context-status').textContent.includes('Index: /selected/context/.supernova/tasks/index.json. Reference: Supernova approved task task_save'), 'context publish result must render index and reference');
contextPublishError = 'context publish failed: bundle already exists';
await el('publish-context').trigger('click');
check(el('context-status').textContent.includes('Context publish rejected: Error: context publish failed: bundle already exists'), 'context publish failure must render explicit error');
check(el('publish-context').disabled === false, 'failed context publish must re-enable retry');
contextPublishError = '';
el('context-query').value = 'activate';
await el('search-context').trigger('click');
check(lastCall('search_context_directory').args.contextRoot === '/selected/context' && lastCall('search_context_directory').args.query === 'activate', 'context search must pass directory and query');
check(el('context-results').children.length === 1 && el('context-results').children[0].children[0].textContent === 'Activate Save', 'context search must render matching indexed task');
check(el('context-results').children[0].children[1].textContent.includes('bundle present'), 'context search must report bundle presence');
check(el('context-status').textContent.includes('Found 1 of 1 indexed task(s) for "activate".'), 'context search result must render counts');
const verifyContextButton = el('context-results').children[0].children[2];
await verifyContextButton.trigger('click');
check(lastCall('verify_context_task').args.contextRoot === '/selected/context' && lastCall('verify_context_task').args.taskId === 'task_save', 'context verification must target directory and searched task');
check(el('context-status').textContent.includes('Verified context task task_save: 6 file(s) at /selected/context/.supernova/tasks/task_save.'), 'context verification must render file count and bundle path');
contextVerifyError = 'context bundle asset hash mismatch';
await verifyContextButton.trigger('click');
check(el('context-status').textContent.includes('Context verification rejected: Error: context bundle asset hash mismatch'), 'context verification failure must render explicit error');
check(verifyContextButton.disabled === false, 'failed context verification must re-enable retry');
contextVerifyError = '';
await el('verify-context-index').trigger('click');
check(lastCall('verify_context_index').args.contextRoot === '/selected/context' && el('context-status').textContent.includes('Verified 1/1 indexed context task(s).'), 'context index verification must render complete success');
contextIndexFailure = true;
await el('verify-context-index').trigger('click');
check(el('context-status').textContent.includes('Verified 0/1 indexed context task(s). First failure: task_save: context bundle asset hash mismatch: task.md.'), 'context index verification must aggregate first failure');
check(el('verify-context-index').disabled === false, 'partial index failure must re-enable retry');
contextIndexError = 'context index is invalid';
await el('verify-context-index').trigger('click');
check(el('context-status').textContent.includes('Context index verification rejected: Error: context index is invalid') && el('verify-context-index').disabled === false, 'invalid index must render explicit error and re-enable');
contextIndexError = '';
contextIndexFailure = false;
contextSearchError = 'context index is invalid';
await el('search-context').trigger('click');
check(el('context-results').children.length === 0 && el('context-status').textContent.includes('Context search rejected: Error: context index is invalid'), 'context search failure must clear stale results and show error');
check(el('search-context').disabled === false, 'failed context search must re-enable retry');
contextSearchError = '';

contextSearchFixture = [
  { taskId: 'task_a', title: 'Zeta', status: 'approved', bundlePath: '.supernova/tasks/task_a', updatedAtMs: 300, bundleExists: true },
  { taskId: 'task_c', title: 'Alpha', status: 'approved', bundlePath: '.supernova/tasks/task_c', updatedAtMs: 200, bundleExists: true },
  { taskId: 'task_b', title: 'Beta', status: 'approved', bundlePath: '.supernova/tasks/task_b', updatedAtMs: 100, bundleExists: false },
];
el('context-query').value = '';
await el('search-context').trigger('click');
const contextResultIds = () => el('context-results').children.map(row => row.children[1].textContent.split(' · ')[0]);
const contextSortCalls = commandCount('search_context_directory');
check(contextResultIds().join('|') === 'task_a|task_c|task_b', 'context search must default to newest updated first');
el('context-sort').value = 'updated_asc';
await el('context-sort').trigger('change');
check(contextResultIds().join('|') === 'task_b|task_c|task_a', 'oldest-updated sort must reverse timestamps');
el('context-sort').value = 'title_asc';
await el('context-sort').trigger('change');
check(contextResultIds().join('|') === 'task_c|task_b|task_a', 'title sort must be case-insensitive and stable');
el('context-sort').value = 'task_id_asc';
await el('context-sort').trigger('change');
check(contextResultIds().join('|') === 'task_a|task_b|task_c', 'task ID sort must order IDs lexically');
check(commandCount('search_context_directory') === contextSortCalls, 'changing context sort must reorder locally without another search');
el('context-root').value = '/changed/context';
const sortedVerify = el('context-results').children[0].children[2];
await sortedVerify.trigger('click');
check(lastCall('verify_context_task').args.contextRoot === '/selected/context' && lastCall('verify_context_task').args.taskId === 'task_a', 'sorted results must verify against the original search directory');
check(el('context-results').children[1].children[1].textContent.includes('bundle missing'), 'sorted rows must preserve bundle presence metadata');
el('context-root').value = '/selected/context';
contextSearchFixture = [];
el('context-sort').value = 'updated_desc';
el('context-query').value = 'activate';
await el('search-context').trigger('click');
contextSearchFixture = null;

await el('export-bundle').trigger('click');
check(commandCount('export_project_bundle') === 0, 'blank export directory must not invoke backend');
el('export-output').value = '/tmp/export';
el('export-annotated').value = 'assets/masks/save.png';
await el('export-bundle').trigger('click');
check(lastCall('export_project_bundle').args.evidenceId === 'ev_test', 'export must target selected evidence');
check(lastCall('export_project_bundle').args.taskId === 'task_save', 'approved task id must pass to export');
check(lastCall('export_project_bundle').args.annotatedAssetRef === 'assets/masks/save.png', 'export must pass selected annotated asset');
check(el('export-clipboard').hidden === false, 'exported Markdown must be visible');
check(el('verify-export-bundle').hidden === false, 'verify button must appear after export');
await el('verify-export-bundle').trigger('click');
check(lastCall('verify_project_export').args.outputDir === '/tmp/export', 'verify must target exported directory');
check(el('export-status').textContent.includes('Verified 5 file(s) for task_save'), 'verification result must render');
check(el('verify-export-bundle').disabled === false, 'verification button must remain usable');
check(el('copy-export-markdown').hidden === false, 'copy button must appear after export');
await el('copy-export-markdown').trigger('click');
check(lastCall('copy_export_markdown').args.text === el('export-clipboard').textContent, 'copy must use exported Markdown');
check(el('export-status').textContent.includes('Copied'), 'clipboard result must render');

el('import-bundle-dir').value = '/tmp/bundle';
await el('import-project-bundle').trigger('click');
check(lastCall('import_project_bundle').args.bundleDir === '/tmp/bundle', 'import must target selected bundle directory');
check(lastCall('import_project_bundle').args.projectDir === '/tmp/project', 'import must target destination project directory');
check(el('project-status').textContent.includes('Imported bundle as revision 1'), 'import result must render');
check(el('project-replay').hidden === false, 'imported project must open in replay view');
check(el('project-summary').textContent.includes('evidence ev_test'), 'imported project summary must render');

await el('load-project-editor').trigger('click');
check(el('create-child-version').disabled === false, 'loaded editor must enable child version creation');
await el('create-child-version').trigger('click');
check(commandCount('create_project_child_version') === 0, 'blank feedback must not create a child version');
check(el('feedback-status').textContent.includes('Enter what was insufficient'), 'blank feedback must show validation');
el('feedback-summary').value = 'Role was not clear';
el('feedback-details').value = 'Consolidate loaded corrections';
await el('create-child-version').trigger('click');
check(lastCall('create_project_child_version').args.evidenceId === 'ev_test', 'child version must target selected evidence');
check(lastCall('create_project_child_version').args.versionId === 'v2', 'child version must target selected parent version');
check(lastCall('create_project_child_version').args.feedbackSummary === 'Role was not clear', 'child version must pass feedback summary');
check(el('project-status').textContent.includes('Created child version v3 in revision 6'), 'child version result must render');
check(el('structure').hidden === true, 'child version creation must release editor panel');
check(el('create-child-version').disabled === true, 'released editor must disable child version button');

nextOpenError = true;
await el('open-project').trigger('click');
check(el('project-replay').hidden === true, 'failed open must clear replay');
check(el('project-status').textContent.includes('Open rejected'), 'failed open must render explicit error');
check(el('context-root').value === '/selected/context' && el('context-query').value === 'activate' && el('context-results').children.length === 0, 'failed project open must preserve standalone context search state');

console.log(`shell UI interaction tests passed: ${assertions} assertions`);
