// What Settings reads, as a daemon with nothing set up yet answers it.

import type {
  Capabilities,
  DaemonView,
  DesignCatalog,
  DeviceView,
  KindSetting,
  LanView,
  LocalModels,
  LocalWebSettingsView,
  LogsView,
  MemoryOverview,
  MemorySettings,
  MemoryView,
  OrgInfo,
  RecordLimitView,
  StorageKept,
  StorageView,
  VoiceSettingsView,
} from '../src/api.generated'
import { NOW, SERVER } from './thread'
import { PROJECTS, WORKSPACES } from './world'

const EVERYTHING: Capabilities = {
  answer_permissions: true,
  send_prompts: true,
  run_agents: true,
  review: true,
  sample: true,
  page_tools: true,
}

const device = (id: string, name: string, here: boolean, hours: number): DeviceView => ({
  id,
  kind: 'cli',
  name,
  created_ms: NOW - 40 * 24 * 3600_000,
  last_used_ms: NOW - hours * 3600_000,
  online: hours < 1,
  this: here,
  capabilities: EVERYTHING,
  agents: [],
  startable: [],
})

const NO_MEMORY = { memories: 0, files: 0, agents: [], changed_ms: null, unread: [] }
const GIB = 1024 ** 3

export const SETTINGS = {
  '/api/devices': [device('workstation', 'workstation', true, 0), device('laptop', 'laptop', false, 21)] satisfies DeviceView[],
  '/api/org': {
    name: 'Skerry',
    role: 'member',
    may_change: false,
    default_visibility: 'org',
    members: [
      { user: 'you', role: 'member' },
      { user: 'mira', role: 'admin' },
    ],
    projects: PROJECTS.filter((project) => project.server === SERVER).map((project) => project.repo),
    links: false,
    policy: WORKSPACES[1].effective,
    claims: ['github.com/skerry/*'],
    sync: { threads: true, unclaimed: false, agent_status: true, artifacts: true, last_seen: true },
    defaults: {},
  } satisfies OrgInfo,
  '/api/me/notifications': [
    { kind: 'permission', notify: true },
    { kind: 'merge', notify: true },
  ] satisfies KindSetting[],
  '/api/projects/record-limit': {
    workspace: 'work',
    workspace_mib: null,
    project_mib: null,
    effective_mib: 100,
    default_mib: 100,
  } satisfies RecordLimitView,
  '/api/design-systems/catalog': { groups: [{ project: null, systems: [] }] } satisfies DesignCatalog,
  '/api/memory': {
    everywhere: NO_MEMORY,
    projects: PROJECTS.map(({ name, clone }) => ({ name, clone: clone ?? '', count: NO_MEMORY })),
  } satisfies MemoryOverview,
  '/api/memory/settings': { share: true } satisfies MemorySettings,
  '/api/memory/store': { project: null, clone: null, stores: [], rules: [], copilot: null } satisfies MemoryView,
  '/api/local-web': { settings: { search: 'duckduckgo' }, keys: {} } satisfies LocalWebSettingsView,
  '/api/models': {
    server: null,
    runtime: null,
    devices: [],
    room: 24 * GIB,
    models: [],
    pull: null,
    failed: null,
  } satisfies LocalModels,
  '/api/models/search': [],
  '/api/mcp-servers/importable': [],
  '/api/voice/settings': {
    settings: { engine: 'local', language: null },
    key: null,
    key_env: false,
    offline: false,
    workspaces: WORKSPACES.map(({ workspace }) => ({
      id: workspace.id,
      name: workspace.name,
      dictation: {},
      key: null,
      refused_local: null,
      refused_elevenlabs: null,
    })),
  } satisfies VoiceSettingsView,
  '/api/daemon': {
    version: 'demo',
    exe: null,
    started_ms: NOW - 6 * 3600_000,
    replaced: false,
    installed: null,
    working: 0,
    restart_waiting: false,
    log: '~/.local/share/silt/logs/daemon.jsonl',
  } satisfies DaemonView,
  '/api/storage': { used: 1.3 * GIB, files: 412, budget: 20 * GIB, budget_gib: 20, checked: null } satisfies StorageView,
  '/api/storage/kept': {
    parts: [],
    held: [],
    adopted_files: 0,
    adopted_bytes: 0,
    snapshot_files: 0,
    snapshot_bytes: 0,
  } satisfies StorageKept,
  '/api/logs': { runs: 1, kept_bytes: 48_000, keeps_at_most_bytes: 80 * 1024 ** 2, current: null } satisfies LogsView,
  '/api/lan': {
    state: 'off',
    error: null,
    machine: 'workstation',
    person: null,
    host: 'workstation.local',
    port: 7419,
    addresses: [],
    fingerprint: null,
    renews_ms: null,
    trust_url: null,
    trust_qr_svg: null,
    firewall: null,
    asks: [],
    phones: [],
    pairing: null,
  } satisfies LanView,
}
