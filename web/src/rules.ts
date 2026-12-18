// A workspace's rules as the web UI shows them (ADR 0065). The daemon
// enforces them; this only greys out what it would refuse, and says why.

import type { DictationEngine, Policy, Preset, WorkspaceView, WorkspacesView } from './api'

/** The agents rules name, with their CLI's and ACP adapter's ids, as `silt_workspace::KNOWN_AGENTS` lists them. */
export const KNOWN_AGENTS: { key: string; ids: string[]; name: string }[] = [
  { key: 'claude', ids: ['claude-code', 'claude-acp'], name: 'Claude Code' },
  { key: 'codex', ids: ['codex', 'codex-acp'], name: 'Codex' },
  { key: 'qudiks', ids: ['qudiks', 'qudiks-acp'], name: 'Qudiks' },
  { key: 'copilot', ids: ['copilot-cli', 'github-copilot-cli'], name: 'GitHub Copilot' },
  { key: 'gemini', ids: ['gemini-cli', 'gemini'], name: 'Gemini CLI' },
  { key: 'agy', ids: ['antigravity-cli', 'antigravity-acp'], name: 'Antigravity' },
  { key: 'opencode', ids: ['opencode', 'opencode-v2'], name: 'OpenCode' },
  { key: 'local', ids: ['local'], name: 'Silt on a local model' },
]

/** The agents that run on local models, as `silt_workspace::LOCAL_AGENTS` lists them. */
export const LOCAL_AGENTS = ['local', 'claude']

export function agentKey(id: string): string {
  return KNOWN_AGENTS.find((agent) => agent.ids.includes(id) || agent.key === id)?.key ?? id.toLowerCase()
}

/** What an agent is called, by its id, key or command; itself where Silt doesn't know it. */
export function agentName(id: string): string {
  const key = agentKey(id)
  return KNOWN_AGENTS.find((agent) => agent.key === key)?.name ?? id
}

/** A rule's entry as its agent and the account it names, if any: `agy:acme`, or `agy` for every account (ADR 0230). */
export function splitEntry(entry: string): { agent: string; account?: string } {
  const at = entry.indexOf(':')
  return at < 0 ? { agent: entry } : { agent: entry.slice(0, at), account: entry.slice(at + 1) }
}

/**
 * Whether a rule's list lets `agent` run on `account`, as `silt_workspace::list_allows` decides: it names the agent
 * alone, which allows every account, or that account. With no account, whether it allows any of the agent's.
 */
export function listAllows(list: readonly string[], agent: string, account?: string): boolean {
  const key = agentKey(agent)
  if (list.includes(key)) return true
  return account === undefined ? list.some((entry) => splitEntry(entry).agent === key) : list.includes(`${key}:${account}`)
}

/**
 * The chips an Agents rule shows for an agent (ADR 0230): one per account where it has several on this machine, else one
 * for the agent.
 */
export function ruleChips(key: string, accounts: readonly string[]): string[] {
  return accounts.length > 1 ? accounts.map((name) => `${key}:${name}`) : [key]
}

/** Whether a rule's chip is ticked: its account's allowed, or for an agent's own chip, any of its accounts. */
export function chipTicked(list: readonly string[], chip: string): boolean {
  const { agent, account } = splitEntry(chip)
  return listAllows(list, agent, account)
}

/**
 * The list after `chip` is ticked or unticked. With every account of its agent on this machine ticked, the list keeps
 * the bare agent, so accounts added later are allowed too; with some, it keeps those accounts, and any it names that
 * aren't on this machine.
 */
export function toggleChip(list: readonly string[], chip: string, accounts: readonly string[]): string[] {
  const { agent, account } = splitEntry(chip)
  const others = list.filter((entry) => splitEntry(entry).agent !== agent)
  if (account === undefined) return chipTicked(list, chip) ? others : [...others, agent]
  const ticked = accounts.filter((name) => (name === account ? !chipTicked(list, chip) : listAllows(list, agent, name)))
  if (ticked.length === accounts.length) return [...others, agent]
  const elsewhere = list.filter((entry) => {
    const named = splitEntry(entry)
    return named.agent === agent && named.account !== undefined && !accounts.includes(named.account)
  })
  return [...others, ...elsewhere, ...ticked.map((name) => `${agent}:${name}`)]
}

/** What a rule's entry is called: `Antigravity`, or `Antigravity · Acme` with the account's label where it's known. */
export function entryName(entry: string, label?: (agent: string, account: string) => string | undefined): string {
  const { agent, account } = splitEntry(entry)
  const name = KNOWN_AGENTS.find((known) => known.key === agent)?.name ?? agent
  return account === undefined ? name : `${name} · ${label?.(agent, account) ?? account}`
}

const LATITUDE: Record<Preset, number> = {
  ask_for_everything: 0,
  plan: 1,
  ask_before_commands: 2,
  auto: 3,
  full_access: 4,
}

export const PRESET_LABELS: Record<Preset, string> = {
  ask_for_everything: 'Ask for everything',
  plan: 'Plan',
  ask_before_commands: 'Ask before commands',
  auto: 'Auto',
  full_access: 'Full access',
}

export function within(preset: Preset, cap: Preset | null | undefined): boolean {
  return !cap || LATITUDE[preset] <= LATITUDE[cap]
}

/** Whose rules a workspace's effective rule comes from, for the reason under what it refuses. */
function whose(view: WorkspaceView, rule: (policy: Policy) => boolean): string {
  const org = view.org_policy
  return org && rule(org.policy) ? `${org.org}'s policy` : 'your rules'
}

/** Why `agent` can't start in the workspace, on `account` if named, else on any of its accounts; nothing when it can. */
export function agentRefused(view: WorkspaceView | undefined, agent: string, account?: string): string | undefined {
  // A Local only workspace runs Silt's own agent, and Claude Code on a local model (ADR 0092).
  if (view?.effective.local_only && !LOCAL_AGENTS.includes(agentKey(agent)))
    return `Local only · ${view.workspace.name} runs local models only`
  const allowed = view?.effective.agents
  if (!view || !allowed || listAllows(allowed, agent, account)) return undefined
  return `Not allowed in ${view.workspace.name} · ${whose(view, (policy) => Boolean(policy.agents && !listAllows(policy.agents, agent, account)))}`
}

/**
 * The most an agent may do without asking under `policy`: in Silt's sandbox, its own cap when one is set, else the one
 * outside it (ADR 0172). `sandboxed` is whether this agent runs there, by the rules unless a thread chose.
 */
export function capOf(policy: Policy, sandboxed: boolean = policy.silt_sandbox ?? false): Preset | null | undefined {
  return sandboxed ? (policy.max_preset_sandboxed ?? policy.max_preset) : policy.max_preset
}

/** Why `preset` isn't allowed in the workspace, or nothing when it is. */
export function presetRefused(view: WorkspaceView | undefined, preset: Preset, sandboxed?: boolean): string | undefined {
  if (!view) return undefined
  const inside = sandboxed ?? view.effective.silt_sandbox ?? false
  const cap = capOf(view.effective, inside)
  if (within(preset, cap)) return undefined
  const source = whose(view, (policy) => !within(preset, capOf(policy, inside)))
  return `${source === 'your rules' ? 'Your rules allow' : `${source.replace("'s policy", '')} allows`} at most ${PRESET_LABELS[cap!]}`
}

/** The workspace a project is in, by its repository, else the default. */
export function workspaceOf(
  views: WorkspacesView | undefined,
  repo: string,
  workspace?: string | null,
): WorkspaceView | undefined {
  if (!views?.workspaces) return undefined
  const id =
    workspace ??
    views.workspaces.find((view) => view.projects.some((project) => project.repo === repo))?.workspace.id ??
    views.default
  return views.workspaces.find((view) => view.workspace.id === id)
}

/** The rules in effect, in a line: `Copilot only · at most Ask before commands · sandboxed`. */
export function rulesLine(policy: Policy): string {
  const parts: string[] = []
  if (policy.agents) {
    const names = policy.agents.map((entry) => entryName(entry))
    parts.push(names.length === 0 ? 'no agent' : `${names.join(', ')} only`)
  }
  if (policy.max_preset && policy.max_preset !== 'full_access') parts.push(`at most ${PRESET_LABELS[policy.max_preset]}`)
  const inside =
    policy.max_preset_sandboxed && policy.max_preset_sandboxed !== policy.max_preset ? policy.max_preset_sandboxed : null
  if (policy.custom_agents === false) parts.push('no custom agents')
  if (policy.silt_sandbox) parts.push(inside ? `in Silt's sandbox, up to ${PRESET_LABELS[inside]}` : "in Silt's sandbox")
  else if (inside) parts.push(`up to ${PRESET_LABELS[inside]} in Silt's sandbox`)
  if (policy.isolated) parts.push("other workspaces' files hidden")
  else if (policy.sandbox) parts.push("agent's sandbox required")
  if (policy.home_locked) parts.push('home locked')
  if (policy.local_only) parts.push(policy.wide_history ? 'local only, history across it' : 'local only, history by project')
  else if (policy.dictation)
    parts.push(
      policy.dictation.length === 0
        ? 'no dictation'
        : policy.dictation.includes('elevenlabs')
          ? policy.dictation.includes('local')
            ? 'dictation anywhere'
            : 'dictation through ElevenLabs only'
          : 'dictation on the machine only',
    )
  return parts.join(' · ')
}

export function serverLine(view: WorkspaceView): string {
  const server = view.workspace.server
  if (!server) return 'this machine only'
  const host = server.url.replace(/^\w+:\/\//, '').replace(/\/.*$/, '')
  return view.org_policy ? `${view.org_policy.org} on ${host}` : host
}

/** The preset a mode answers as, as the daemon maps it (ADR 0048): `undefined` for one it doesn't know. */
function modePreset(mode: string): Preset | undefined {
  const key = mode.split('#').pop() ?? mode
  if (key === 'plan') return 'plan'
  if (key === 'default' || key === 'read-only') return 'ask_for_everything'
  if (key === 'acceptEdits' || key === 'accept-edits') return 'ask_before_commands'
  if (key === 'auto') return 'auto'
  if (['bypassPermissions', 'dontAsk', 'full-access', 'autopilot'].includes(key)) return 'full_access'
  return undefined
}

/** Why the agent's `mode` isn't allowed in the workspace, or nothing when it is. Copilot's modes say how it works, not what it asks (ADR 0124). */
export function modeRefused(
  view: WorkspaceView | undefined,
  agent: string,
  mode: string,
  sandboxed?: boolean,
): string | undefined {
  const cap = view && capOf(view.effective, sandboxed)
  if (!view || !cap || cap === 'full_access') return undefined
  const preset = modePreset(mode)
  if (preset) return presetRefused(view, preset, sandboxed)
  return agentKey(agent) === 'copilot'
    ? undefined
    : `Not known to Silt; ${presetRefused(view, 'full_access', sandboxed)?.toLowerCase() ?? 'refused'}`
}

/** The engines dictation may use, as rules name and show them (ADR 0168). */
export const DICTATION_ENGINES: { engine: DictationEngine; name: string; icon: 'mic' | 'cloud' }[] = [
  { engine: 'local', name: 'On this machine', icon: 'mic' },
  { engine: 'elevenlabs', name: 'ElevenLabs Scribe', icon: 'cloud' },
]

/** The engines a rule allows, as the rules table says them. */
export function enginesText(engines: DictationEngine[] | null): string {
  if (engines === null) return ''
  if (engines.length === 0) return 'No dictation'
  const names = DICTATION_ENGINES.filter(({ engine }) => engines.includes(engine)).map(({ name }) => name)
  return names.length === DICTATION_ENGINES.length ? 'Any engine' : `${names.join(' and ')} only`
}
