import { useQuery, useQueryClient } from '@tanstack/react-query'
import { type ReactNode, useState } from 'react'
import { PRESETS, permissionModes, startSettings } from '../agentState'
import { missingSystem } from '../artifacts'
import { Link } from '@tanstack/react-router'
import {
  type AgentChoice,
  type AgentDefaults,
  api,
  type DictationEngine,
  type WorkspaceDictation,
  type MatchRule,
  type Policy,
  type Preset,
  type Workspace,
  type WorkspaceView,
  type Workspaces as WorkspacesFile,
} from '../api'
import type { AskPolicy, CloudPolicy } from '../api.generated'
import { keys, message } from '../query'
import { PRESET_LABELS, capOf, enginesText, listAllows, rulesLine, serverLine, within } from '../rules'
import { useAccounts } from '../accounts'
import { WorkspaceAccounts } from './AgentAccounts'
import { serverName } from '../served'
import { SETTINGS_HEADING } from '../settingsContext'
import { Button, Dialog, EmptyState, Icon, Input, Select, cx, toast } from '../ui'
import { KeyField } from './Dictation'
import { settingLabel } from '../agentSettings'
import { parseLimit } from '../recordLimit'
import { WorkspaceRecordLimit } from './RecordLimit'
import { ReachSettings, WorkspacePlugins } from './Sandbox'
import { WorkspaceBadge } from './WorkspaceSwitcher'
import { AgentMarks, AgentToggles, CapText, EVERY_ACCOUNT_SAYS, EngineToggles, PresetSteps, SandboxedCap } from './PolicyControls'

/** A workspace's id from its name, as `silt workspace new` makes it. */
function slug(name: string): string {
  return name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 40)
}

function editable(view: { default: string; workspaces: WorkspaceView[] }): WorkspacesFile {
  return { default: view.default, workspaces: view.workspaces.map((shown) => shown.workspace) }
}

const SUB = 'text-xs text-fg-2'
const ROW = 'grid grid-cols-1 gap-2 border-b border-line-subtle px-4 py-3 last:border-b-0 md:grid-cols-[200px_minmax(0,1fr)]'

/** Settings › Workspaces (ADR 0065): each workspace's server, projects, defaults, agent accounts and rules. */
export function WorkspacesSettings() {
  const queries = useQueryClient()
  const view = useQuery({ queryKey: keys.workspaces, queryFn: api.workspaces })
  const status = useQuery({ queryKey: keys.status, queryFn: api.status })
  const agents = useQuery({ queryKey: keys.agents, queryFn: api.agents })
  const designSystems = useQuery({ queryKey: keys.designSystems, queryFn: () => api.designSystems() })
  const accounts = useAccounts()
  const [picked, setPicked] = useState<string>()
  const [draft, setDraft] = useState<WorkspacesFile>()
  const [error, setError] = useState<string>()
  // A record limit as typed, by workspace, while it isn't one the draft can take.
  const [limitTexts, setLimitTexts] = useState<Record<string, string>>({})
  const limitInvalid = Object.values(limitTexts).some((text) => !parseLimit(text).ok)
  const [newName, setNewName] = useState('')
  const [leaving, setLeaving] = useState(false)
  if (!view.data)
    return (
      <section aria-label="Workspaces" className="text-sm text-fg-2">
        Loading workspaces…
      </section>
    )
  const file = draft ?? editable(view.data)
  const chosenId = picked && file.workspaces.some((workspace) => workspace.id === picked) ? picked : file.default
  const workspace = file.workspaces.find((candidate) => candidate.id === chosenId) ?? file.workspaces[0]!
  const shown = view.data.workspaces.find((candidate) => candidate.workspace.id === workspace.id)
  const org = shown?.org_policy ?? null
  const servers = status.data?.servers ?? []
  const change = (next: Partial<Workspace>) =>
    setDraft({
      ...file,
      workspaces: file.workspaces.map((candidate) => (candidate.id === workspace.id ? { ...candidate, ...next } : candidate)),
    })
  const changePolicy = (next: Partial<Policy>) => change({ policy: { ...workspace.policy, ...next } })
  const save = () => {
    if (!draft) return
    setError(undefined)
    api.setWorkspaces(draft).then(
      () => {
        setDraft(undefined)
        setLimitTexts({})
        void queries.invalidateQueries({ queryKey: keys.workspaces })
        void queries.invalidateQueries({ queryKey: keys.recordLimits })
        void queries.invalidateQueries({ queryKey: keys.threads })
        void queries.invalidateQueries({ queryKey: keys.projects })
        toast('Workspaces saved', 'ok')
      },
      (failure: unknown) => setError(message(failure)),
    )
  }
  const add = () => {
    const id = slug(newName)
    if (!id || file.workspaces.some((candidate) => candidate.id === id))
      return setError(id ? `There's a workspace ${id} already.` : 'Give the workspace a name.')
    const made: Workspace = { id, name: newName.trim(), server: null, rules: [], defaults: {}, env: {}, policy: {} }
    setDraft({ ...file, workspaces: [...file.workspaces, made] })
    setPicked(id)
    setNewName('')
  }
  const locked = Boolean(org?.policy.home_locked)
  // The org's workspace: its server sets its name, server and claims (ADR 0172).
  const held = Boolean(workspace.org && workspace.server)
  const claims = workspace.org?.claims ?? []
  const setBy = `Set by ${workspace.name}`
  const effective = shown?.effective ?? workspace.policy
  // Whose a default is, in an org's workspace: its admins' until the member changes it (ADR 0172).
  const orgSays = <T,>(mine: T | null | undefined, theirs: T | null | undefined, name: (value: T) => string) =>
    held && theirs != null ? (
      <span className={cx(SUB, mine !== theirs && 'text-accent-fg')}>
        {mine === theirs ? `${workspace.name}'s default` : `Changed from ${name(theirs)}`}
      </span>
    ) : null
  return (
    <section aria-label="Workspaces" className="flex flex-col gap-5">
      <div className="flex flex-col gap-1">
        <h2 className={SETTINGS_HEADING}>Workspaces</h2>
        <p className="text-sm text-fg-2">
          A workspace is a set of projects with one server, defaults for new threads, and rules for the agents started in it.
          Agents in one never see another's threads.
        </p>
      </div>
      <div role="tablist" aria-label="workspaces" className="flex flex-wrap items-center gap-1.5">
        {file.workspaces.map((candidate) => (
          <button
            key={candidate.id}
            type="button"
            role="tab"
            aria-selected={candidate.id === workspace.id}
            onClick={() => setPicked(candidate.id)}
            className={cx(
              'inline-flex items-center gap-2 rounded-md border px-2.5 py-1.5 text-sm max-md:min-h-11',
              candidate.id === workspace.id ? 'border-line-strong bg-accent-tint' : 'border-line hover:bg-surface-2',
            )}
          >
            <WorkspaceBadge name={candidate.name} size={20} />
            {candidate.name}
            {candidate.id === file.default && <span className="font-mono text-2xs text-fg-2">default</span>}
          </button>
        ))}
        <form
          className="flex items-center gap-1.5"
          onSubmit={(event) => {
            event.preventDefault()
            add()
          }}
        >
          <Input
            aria-label="new workspace's name"
            placeholder="New workspace"
            value={newName}
            onChange={(event) => setNewName(event.target.value)}
            className="w-40 text-xs"
          />
          <Button type="submit" icon="plus" disabled={!newName.trim()}>
            Add
          </Button>
        </form>
      </div>

      {workspace.left && (
        <p role="note" className="rounded-md bg-surface-2 px-3 py-2 text-sm text-fg-1">
          {workspace.left.removed
            ? `An admin removed you from this org on ${new Date(workspace.left.at_ms).toLocaleDateString()}.`
            : `You left this org on ${new Date(workspace.left.at_ms).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })}.`}{' '}
          {shown?.leave_pending ? `${serverName(workspace.left.server)} will be told when this machine next reaches it.` : ''} Its
          patterns are now your own rules, and this workspace is yours to change or remove.
        </p>
      )}
      {held && (
        <p role="note" className="rounded-md bg-info-tint px-3 py-2 text-sm text-info">
          {shown?.waiting_for_policy
            ? `Waiting for ${workspace.name}'s policy. Agents in its projects can't start until it arrives.`
            : `Managed by ${workspace.name}. Its server sets the name, the server and the projects it claims.`}
        </p>
      )}

      <div className="flex flex-wrap items-center gap-3">
        <WorkspaceBadge name={workspace.name} size={32} />
        <div className="flex min-w-0 flex-1 flex-col">
          {held ? (
            <span className="flex items-baseline gap-2">
              <span className="text-base font-medium">{workspace.name}</span>
              <span className={SUB}>{setBy}</span>
            </span>
          ) : (
            <Input
              aria-label="workspace name"
              value={workspace.name}
              onChange={(event) => change({ name: event.target.value })}
              className="max-w-xs text-base font-medium"
            />
          )}
          <span className={cx(SUB, 'mt-1 font-mono')}>
            {shown
              ? `${shown.projects.length} ${shown.projects.length === 1 ? 'project' : 'projects'} · ${serverLine(shown)}`
              : 'new · not saved yet'}
          </span>
        </div>
        {held && !draft && (
          <Button variant="ghost" onClick={() => setLeaving(true)}>
            Leave {workspace.name}…
          </Button>
        )}
        {workspace.id !== file.default && (
          <>
            <Button onClick={() => setDraft({ ...file, default: workspace.id })}>Make default</Button>
            {!held && (
              <Button
                variant="ghost"
                onClick={() => {
                  setDraft({ ...file, workspaces: file.workspaces.filter((candidate) => candidate.id !== workspace.id) })
                  setPicked(file.default)
                }}
              >
                Remove
              </Button>
            )}
          </>
        )}
      </div>

      <Dialog open={leaving} onClose={() => setLeaving(false)} title={`Leave ${workspace.name}?`}>
        <div className="flex flex-col gap-3 text-sm">
          <p>
            {workspace.name}'s rules stop applying on this machine. The {workspace.name} workspace and its{' '}
            {shown ? `${shown.projects.length} ${shown.projects.length === 1 ? 'project' : 'projects'}` : 'projects'} stay here,
            as yours.
          </p>
          <ul className="flex flex-col gap-1 rounded-md bg-surface-2 p-2.5 text-xs">
            <li>
              Takes effect at once, even offline. {serverName(workspace.server?.url ?? '')} is told when this machine next reaches
              it, and signs out your other machines.
            </li>
            <li>What hasn't synced yet stays on this machine</li>
            <li>Threads already on {serverName(workspace.server?.url ?? '')} stay there</li>
          </ul>
          <p className="text-xs text-fg-2">To stop syncing but keep {workspace.name}'s rules, sign out instead.</p>
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => setLeaving(false)}>
              Cancel
            </Button>
            <Button
              variant="danger"
              onClick={() => {
                setLeaving(false)
                api.leaveOrg(workspace.server?.url ?? '').then(
                  (said) => {
                    toast(said, 'ok')
                    void queries.invalidateQueries({ queryKey: keys.workspaces })
                    void queries.invalidateQueries({ queryKey: keys.status })
                    void queries.invalidateQueries({ queryKey: keys.org })
                  },
                  (failure: unknown) => setError(message(failure)),
                )
              }}
            >
              Leave {workspace.name}
            </Button>
          </div>
        </div>
      </Dialog>

      <Section title="Where its threads sync">
        <div className={ROW}>
          <span className="flex flex-col gap-0.5">
            <span>Server</span>
            <span className={SUB}>One server per workspace, or none</span>
          </span>
          <span className="flex flex-col gap-1.5">
            <span className="flex flex-wrap gap-1.5">
              <Select
                aria-label="server"
                disabled={locked || held}
                value={workspace.server?.url ?? ''}
                onChange={(event) => change({ server: event.target.value ? { url: event.target.value } : null })}
              >
                <option value="">This machine only</option>
                {servers.map((server) => (
                  <option key={server.url} value={server.url}>
                    {serverName(server.url)}
                  </option>
                ))}
              </Select>
            </span>
            <span className={SUB}>
              {held
                ? `${setBy}. ${org?.policy.home_locked ? 'No other server, and not this machine only.' : 'Its policy applies here.'}`
                : locked
                  ? `${org!.org} keeps its projects on ${serverName(org!.server)}: no other server, and not this machine only.`
                  : workspace.server
                    ? `${org ? `${org.org}'s` : "The server's org"} policy applies here too.`
                    : 'Threads stay on this machine.'}
            </span>
          </span>
        </div>
      </Section>

      <Section title="Which projects belong here">
        {claims.map((claim) => (
          <div key={`claim${claim}`} className="flex items-center gap-2 border-b border-line-subtle px-4 py-2.5 last:border-b-0">
            <span className="rounded-sm border border-line px-1.5 font-mono text-2xs text-fg-2">remote</span>
            <span className="min-w-0 flex-1 truncate font-mono text-xs">{claim}</span>
            <span className={SUB}>{projectsClaimed(shown, claim)}</span>
            <span className={cx(SUB, 'flex items-center gap-1')}>
              <Icon name="lock" className="h-3 w-3" />
              {setBy}
            </span>
          </div>
        ))}
        {workspace.rules.length === 0 && claims.length === 0 && (
          <p className="px-4 py-3 text-sm text-fg-2">
            {workspace.id === file.default
              ? 'No rules needed: as the default, it has every project no other workspace’s rules match, and those you put here yourself.'
              : 'No rules yet: only projects you put here yourself.'}
          </p>
        )}
        {workspace.rules.map((rule, index) => (
          <div
            key={`${rule.kind}${rule.pattern}`}
            className="flex items-center gap-2 border-b border-line-subtle px-4 py-2.5 last:border-b-0"
          >
            <span className="rounded-sm border border-line px-1.5 font-mono text-2xs text-fg-2">{rule.kind}</span>
            <span className="min-w-0 flex-1 truncate font-mono text-xs">{rule.pattern}</span>
            <span className={SUB}>{projectsBy(shown, rule)}</span>
            <Button
              variant="ghost"
              aria-label={`remove the rule ${rule.pattern}`}
              onClick={() => change({ rules: workspace.rules.filter((_, at) => at !== index) })}
            >
              Remove
            </Button>
          </div>
        ))}
        <AddRule onAdd={(rule) => change({ rules: [...workspace.rules, rule] })} />
      </Section>
      <p className={cx(SUB, '-mt-3')}>
        {held && `Projects matching ${workspace.name}'s claims always belong here, whichever workspace you choose for them. `}
        A remote's <code className="font-mono">*</code> is one part of its path, and a trailing{' '}
        <code className="font-mono">**</code> any number of them; a folder covers everything under it. The most specific rule
        wins: a remote beats a folder, a longer match beats a shorter one. A project you put in a workspace yourself ignores
        rules. Projects nothing matches go to{' '}
        <strong>{file.workspaces.find((candidate) => candidate.id === file.default)?.name}</strong>, the default.
      </p>

      <Section title="New threads start with">
        <div className={ROW}>
          <span className="flex flex-col gap-0.5">
            <span>Agent</span>
            {orgSays(
              workspace.defaults.agent,
              workspace.org?.defaults?.agent,
              (id) => (agents.data?.agents ?? []).find((agent) => agent.id === id)?.name ?? id,
            )}
          </span>
          <Select
            aria-label="default agent"
            value={workspace.defaults.agent ?? ''}
            onChange={(event) => change({ defaults: { ...workspace.defaults, agent: event.target.value || null } })}
          >
            <option value="">The project's, else the first installed</option>
            {(agents.data?.agents ?? []).map((agent) => (
              <option key={agent.id} value={agent.id}>
                {agent.name}
              </option>
            ))}
          </Select>
        </div>
        <div className={ROW}>
          <span className="flex flex-col gap-0.5">
            <span>Permissions</span>
            {orgSays(workspace.defaults.preset, workspace.org?.defaults?.preset, (preset) => PRESET_LABELS[preset])}
          </span>
          <PresetSelect
            label="default permissions"
            value={workspace.defaults.preset ?? null}
            onChange={(preset) => change({ defaults: { ...workspace.defaults, preset } })}
          />
        </div>
        <div className={ROW}>
          <span>Chats' permissions</span>
          <PresetSelect
            label="default permissions for chats"
            value={workspace.defaults.chats_preset ?? null}
            onChange={(chats_preset) => change({ defaults: { ...workspace.defaults, chats_preset } })}
          />
        </div>
        <div className={ROW}>
          <span>Design system</span>
          <Select
            aria-label="default design system"
            value={workspace.defaults.design_system ?? ''}
            onChange={(event) => change({ defaults: { ...workspace.defaults, design_system: event.target.value || null } })}
          >
            <option value="">The project's, else none</option>
            {(designSystems.data ?? []).map((system) => (
              <option key={system.name} value={system.name}>
                {system.title}
              </option>
            ))}
            {missingSystem(workspace.defaults.design_system, designSystems.data) && (
              <option value={workspace.defaults.design_system ?? ''}>
                {workspace.defaults.design_system} (not on this machine)
              </option>
            )}
          </Select>
        </div>
        <AgentDefaultsRows
          key={workspace.id}
          agents={agents.data?.agents ?? []}
          preferred={workspace.defaults.agent ?? undefined}
          value={workspace.defaults.agents ?? {}}
          onChange={(next) => change({ defaults: { ...workspace.defaults, agents: next } })}
        />
      </Section>

      <WorkspaceAccounts
        workspace={workspace}
        view={shown}
        onChange={(chosen) => change({ defaults: { ...workspace.defaults, accounts: chosen } })}
      />

      <WorkspaceDictationSection
        workspace={workspace}
        saved={Boolean(shown) && view.data.saved}
        policy={workspace.policy}
        org={org ? { name: org.org, server: org.server, policy: org.policy } : null}
        onChange={(dictation) => change({ dictation })}
      />

      <WorkspaceRecordLimit
        name={workspace.name}
        mib={workspace.defaults.record_limit_mib ?? null}
        projects={(shown?.projects ?? []).map((project) => project.repo)}
        text={limitTexts[workspace.id]}
        onText={(text) =>
          setLimitTexts((was) => {
            const { [workspace.id]: _, ...rest } = was
            return text === undefined ? rest : { ...rest, [workspace.id]: text }
          })
        }
        onChange={(mib) => change({ defaults: { ...workspace.defaults, record_limit_mib: mib } })}
      />

      <Section title="Other variables">
        {Object.entries(workspace.env).map(([name, value]) => (
          <div key={name} className="flex items-center gap-2 border-b border-line-subtle px-4 py-2.5 last:border-b-0">
            <span className="w-48 shrink-0 font-mono text-xs">{name}</span>
            <span className="min-w-0 flex-1 truncate font-mono text-xs">{value}</span>
            <Button
              variant="ghost"
              aria-label={`remove ${name}`}
              onClick={() => change({ env: Object.fromEntries(Object.entries(workspace.env).filter(([kept]) => kept !== name)) })}
            >
              Remove
            </Button>
          </div>
        ))}
        <AddVariable onAdd={(name, value) => change({ env: { ...workspace.env, [name]: value } })} />
      </Section>
      <p className={cx(SUB, '-mt-3')}>Given to every agent started in {workspace.name}, from a terminal or here.</p>

      <ReachSettings
        key={workspace.id}
        workspace={workspace.name}
        policy={workspace.policy}
        org={org ? { name: org.org, policy: org.policy } : null}
        backends={view.data.backends}
        onChange={changePolicy}
      />
      {view.data.saved && <WorkspacePlugins workspace={workspace.id} name={workspace.name} />}

      <section aria-label="Rules" className="flex flex-col gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <h3 className="flex-1 text-sm font-medium">Rules</h3>
          {org && (
            <span className="rounded-sm bg-warn-tint px-2 py-0.5 text-2xs">
              {org.org}'s policy from {serverName(org.server)}
            </span>
          )}
          {shown?.waiting_for_policy && (
            <span className="rounded-sm bg-warn-tint px-2 py-0.5 text-2xs">waiting for the org's policy</span>
          )}
        </div>
        <p className={SUB}>
          Rules refuse, they don't just preselect. Yours can only add to {org ? `${org.org}'s` : "an org's"}, never loosen them.
          Silt enforces them for every agent it starts; it can't stop an agent you run without Silt.
        </p>
        <div className="overflow-x-auto rounded-md border border-line bg-elevated">
          <table className="w-full text-sm">
            <thead>
              <tr className="border-b border-line text-left font-mono text-2xs tracking-[0.04em] text-fg-2 uppercase">
                <th scope="col" className="px-3 py-2 font-medium">
                  Rule
                </th>
                <th scope="col" className="px-3 py-2 font-medium">
                  Yours
                </th>
                <th scope="col" className="px-3 py-2 font-medium">
                  {org ? `${org.org} on ${serverName(org.server)}` : 'Org'}
                </th>
                <th scope="col" className="px-3 py-2 font-medium">
                  In effect
                </th>
              </tr>
            </thead>
            <tbody>
              <Rule
                name="Agents"
                mine={
                  <AgentsInput
                    value={workspace.policy.agents ?? null}
                    onChange={(agents) => changePolicy({ agents })}
                    refused={(key, account) =>
                      org?.policy.agents && !listAllows(org.policy.agents, key, account)
                        ? `${org.org} doesn't allow it`
                        : undefined
                    }
                  />
                }
                theirs={org ? <AgentMarks agents={org.policy.agents} accounts={accounts.data} /> : '—'}
                effect={<AgentMarks agents={effective.agents} accounts={accounts.data} />}
              />
              <Rule
                name="Most it may do without asking"
                mine={
                  <PresetSteps
                    label="most it may do without asking"
                    value={workspace.policy.max_preset ?? null}
                    onChange={(max_preset) => changePolicy({ max_preset })}
                    refused={(preset) =>
                      org && !within(preset, org.policy.max_preset)
                        ? `${org.org} caps it at ${PRESET_LABELS[org.policy.max_preset!]}`
                        : undefined
                    }
                  />
                }
                theirs={org?.policy.max_preset ? <CapText cap={org.policy.max_preset} /> : '—'}
                effect={<CapText cap={effective.max_preset} />}
              />
              <Rule
                name="Inside Silt's sandbox"
                mine={
                  <SandboxedCap
                    label="most it may do in Silt's sandbox"
                    policy={workspace.policy}
                    onChange={(max_preset_sandboxed) => changePolicy({ max_preset_sandboxed })}
                    refused={(preset) =>
                      org && !within(preset, capOf(org.policy, true))
                        ? `${org.org} caps it at ${PRESET_LABELS[capOf(org.policy, true)!]} there`
                        : undefined
                    }
                  />
                }
                theirs={org && capOf(org.policy, true) ? <CapText cap={capOf(org.policy, true)} /> : '—'}
                effect={<CapText cap={capOf(effective, true)} />}
              />
              <AskRules
                mine={workspace.policy.asks ?? {}}
                theirs={org?.policy.asks}
                effect={effective.asks ?? {}}
                onChange={(asks) => changePolicy({ asks })}
                orgName={org?.org}
              />
              <CloudRules
                mine={workspace.policy.cloud ?? {}}
                theirs={org?.policy.cloud}
                effect={effective.cloud ?? {}}
                onChange={(cloud) => changePolicy({ cloud })}
                orgName={org?.org}
              />
              <Rule
                name="Agent's own sandbox"
                mine={
                  workspace.policy.isolated ? (
                    <span className="text-xs text-fg-2">on, to hide other workspaces' files</span>
                  ) : (
                    <Toggle
                      label="require the agent's sandbox"
                      on={Boolean(workspace.policy.sandbox)}
                      onChange={(sandbox) => changePolicy({ sandbox })}
                    />
                  )
                }
                theirs={org?.policy.sandbox ? 'Required' : '—'}
                effect={
                  effective.sandbox || effective.isolated
                    ? effective.silt_sandbox
                      ? "Required; Silt's sandbox answers it"
                      : 'Required'
                    : 'Not required'
                }
              />
              <Rule
                name="Hide other workspaces' files"
                mine={
                  <Toggle
                    label="hide other workspaces' files"
                    on={Boolean(workspace.policy.isolated)}
                    onChange={(isolated) => changePolicy({ isolated })}
                  />
                }
                theirs={org?.policy.isolated ? 'On' : '—'}
                effect={effective.isolated ? 'On' : 'Off'}
              />
              <Rule
                name="Local only"
                mine={
                  <Toggle
                    label="local only"
                    on={Boolean(workspace.policy.local_only)}
                    disabled={Boolean(workspace.server)}
                    onChange={(local_only) => changePolicy({ local_only })}
                  />
                }
                theirs="—"
                effect={
                  effective.local_only
                    ? 'Local models only; nothing leaves this machine'
                    : workspace.server
                      ? 'Needs no server'
                      : 'Off'
                }
              />
              <Rule
                name="Dictation"
                mine={
                  <EnginesInput
                    value={workspace.policy.dictation ?? null}
                    onChange={(dictation) => changePolicy({ dictation })}
                    refused={(engine) =>
                      org?.policy.dictation && !org.policy.dictation.includes(engine) ? `${org.org} doesn't allow it` : undefined
                    }
                  />
                }
                theirs={org?.policy.dictation ? enginesText(org.policy.dictation) : '—'}
                effect={effective.local_only ? 'On this machine only' : enginesText(effective.dictation ?? null) || 'Any engine'}
              />
              <Rule
                name="Where threads sync"
                mine={
                  <Toggle
                    label="lock where threads sync"
                    on={Boolean(workspace.policy.home_locked)}
                    onChange={(home_locked) => changePolicy({ home_locked })}
                  />
                }
                theirs={org?.policy.home_locked ? `Locked to ${serverName(org.server)}` : '—'}
                effect={effective.home_locked ? 'Locked' : 'Per project'}
              />
            </tbody>
          </table>
        </div>
        <p className={SUB}>
          Silt's history tools always answer an agent only with its own workspace's threads.{' '}
          <strong>Hide other workspaces' files</strong> also keeps the agent's sandbox from reading Silt's data and other
          workspaces' folders directly, so it needs an agent Silt can sandbox that way.
        </p>
        {rulesLine(effective) && <p className="text-xs">In effect: {rulesLine(effective)}</p>}
      </section>

      {(draft || error || limitInvalid) && (
        <div className="sticky bottom-0 flex flex-wrap items-center gap-2 border-t border-line bg-bg py-3">
          {error && <p className="flex-1 text-xs text-danger">{error}</p>}
          {(draft || limitInvalid) && (
            <>
              <span className="flex-1 text-xs text-fg-2">Unsaved changes</span>
              <Button
                variant="ghost"
                onClick={() => {
                  setDraft(undefined)
                  setLimitTexts({})
                }}
              >
                Discard
              </Button>
              <Button variant="primary" onClick={save} disabled={limitInvalid}>
                Save workspaces
              </Button>
            </>
          )}
        </div>
      )}
      {!view.data.saved && !draft && (
        <EmptyState title="One workspace for everything">
          Add a workspace to give some projects their own server, defaults and rules, or run{' '}
          <code className="font-mono">silt workspace new Work --remote 'github.com/acme/*'</code>.
        </EmptyState>
      )}
    </section>
  )
}

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section aria-label={title} className="flex flex-col gap-2">
      <h3 className="text-sm font-medium">{title}</h3>
      <div className="overflow-hidden rounded-md border border-line bg-elevated">{children}</div>
    </section>
  )
}

function Rule({ name, mine, theirs, effect }: { name: string; mine: ReactNode; theirs: ReactNode; effect: ReactNode }) {
  return (
    <tr className="border-b border-line-subtle align-middle last:border-b-0">
      <td className="px-3 py-2">{name}</td>
      <td className="px-3 py-2">{mine}</td>
      <td className="px-3 py-2 text-fg-2">{theirs}</td>
      <td className="bg-accent-tint px-3 py-2 font-medium">{effect}</td>
    </tr>
  )
}

/** Which engines a workspace allows: any, or only those chosen (ADR 0168). */
function EnginesInput({
  value,
  onChange,
  refused,
}: {
  value: DictationEngine[] | null
  onChange: (engines: DictationEngine[] | null) => void
  refused?: (engine: DictationEngine) => string | undefined
}) {
  return (
    <span className="flex flex-col gap-1.5">
      <span
        role="radiogroup"
        aria-label="which dictation engines"
        className="inline-flex self-start overflow-hidden rounded-sm border border-line text-xs"
      >
        {[
          { id: 'any', label: 'Any engine', on: value === null, pick: () => onChange(null) },
          { id: 'only', label: 'Only these', on: value !== null, pick: () => value === null && onChange(['local']) },
        ].map((choice, index) => (
          <button
            key={choice.id}
            type="button"
            role="radio"
            aria-checked={choice.on}
            aria-label={choice.id === 'any' ? 'any dictation engine' : 'only these dictation engines'}
            onClick={choice.pick}
            className={cx(
              'px-2.5 py-1 max-md:min-h-11',
              index > 0 && 'border-l border-line',
              choice.on ? 'bg-accent-tint text-accent-fg' : 'text-fg-2 hover:bg-surface-2',
            )}
          >
            {choice.label}
          </button>
        ))}
      </span>
      <EngineToggles label="allows" value={value ?? []} onChange={onChange} refused={refused} disabled={value === null} />
      {value !== null && value.length === 0 && <span className="text-2xs text-warn-fg">No one can dictate here</span>}
    </span>
  )
}

/** Why `engine` is refused in a workspace with these rules, naming whose rule; nothing where it's allowed. */
function engineRefused(
  engine: DictationEngine,
  name: string,
  policy: Policy,
  org: { name: string; server: string; policy: Policy } | null,
): string | undefined {
  const label = engine === 'elevenlabs' ? 'ElevenLabs' : 'dictation on this machine'
  if (policy.local_only && engine !== 'local') return `${name} is local only, so dictation stays on this machine`
  if (org?.policy.dictation && !org.policy.dictation.includes(engine))
    return `${name}'s rules refuse ${label}: ${org.name}'s policy on ${serverName(org.server)}`
  if (policy.dictation && !policy.dictation.includes(engine)) return `${name}'s rules refuse ${label}: your rules`
  return undefined
}

/** A workspace's own dictation (ADR 0168): its engine, or the machine's, and Scribe's key, the machine's or its own. */
function WorkspaceDictationSection({
  workspace,
  saved,
  policy,
  org,
  onChange,
}: {
  workspace: Workspace
  saved: boolean
  policy: Policy
  org: { name: string; server: string; policy: Policy } | null
  onChange: (dictation: WorkspaceDictation) => void
}) {
  const queries = useQueryClient()
  const voice = useQuery({ queryKey: keys.voiceSettings, queryFn: api.voiceSettings })
  const dictation = workspace.dictation ?? {}
  const machine = voice.data?.settings.engine ?? 'local'
  const engine = dictation.engine ?? machine
  const nameOf = (chosen: DictationEngine) => (chosen === 'elevenlabs' ? 'ElevenLabs Scribe' : 'On this machine')
  const refusedNote = (chosen: DictationEngine) => (engineRefused(chosen, workspace.name, policy, org) ? ' (refused here)' : '')
  const refused = engineRefused(engine, workspace.name, policy, org)
  const kept = voice.data?.workspaces.find((candidate) => candidate.id === workspace.id)?.key ?? null
  return (
    <>
      <Section title="Dictation">
        <div className={ROW}>
          <span>Engine</span>
          <span className="flex flex-col gap-1.5">
            <Select
              aria-label="dictation engine"
              value={dictation.engine ?? ''}
              onChange={(event) => onChange({ ...dictation, engine: (event.target.value || null) as DictationEngine | null })}
            >
              <option value="">
                This machine's: {nameOf(machine)}
                {refusedNote(machine)}
              </option>
              <option value="local">On this machine{refusedNote('local')}</option>
              <option value="elevenlabs">ElevenLabs Scribe{refusedNote('elevenlabs')}</option>
            </Select>
            {refused && (
              <span role="alert" className="flex flex-col gap-0.5 rounded-md bg-warn-tint px-3 py-2 text-xs">
                <span className="font-medium text-fg-1">Dictation in {workspace.name} is refused</span>
                <span className="text-fg-1">
                  {refused.charAt(0).toUpperCase() + refused.slice(1)}. Choose{' '}
                  {engine === 'elevenlabs' ? 'On this machine' : 'ElevenLabs Scribe'} for {workspace.name}.
                </span>
              </span>
            )}
          </span>
        </div>
        {engine === 'elevenlabs' && !refused && (
          <div className={ROW}>
            <span>ElevenLabs key</span>
            <span className="flex flex-col gap-2" role="radiogroup" aria-label="ElevenLabs key">
              <label className="flex cursor-pointer items-start gap-2 text-sm">
                <input
                  type="radio"
                  name={`${workspace.id}-key`}
                  checked={!dictation.own_key}
                  onChange={() => onChange({ ...dictation, own_key: false })}
                  className="mt-1 accent-[var(--accent)]"
                />
                <span className="flex flex-col">
                  <span>This machine's</span>
                  <span className={SUB}>The key in Settings › Dictation.</span>
                </span>
              </label>
              <label className="flex cursor-pointer items-start gap-2 text-sm">
                <input
                  type="radio"
                  name={`${workspace.id}-key`}
                  checked={Boolean(dictation.own_key)}
                  onChange={() => onChange({ ...dictation, own_key: true })}
                  className="mt-1 accent-[var(--accent)]"
                />
                <span className="flex flex-col">
                  <span>Its own</span>
                  <span className={SUB}>Such as your employer's ElevenLabs account. Kept in this machine's keyring.</span>
                </span>
              </label>
              {dictation.own_key && (
                <span className="ml-5">
                  {saved ? (
                    <KeyField
                      workspace={workspace.id}
                      kept={kept}
                      label={`${workspace.name}'s ElevenLabs API key`}
                      onKept={() => void queries.invalidateQueries({ queryKey: keys.voice })}
                    />
                  ) : (
                    <span className={SUB}>Save the workspace first, then add its key.</span>
                  )}
                </span>
              )}
            </span>
          </div>
        )}
      </Section>
      <p className={cx(SUB, '-mt-3')}>
        Where takes in {workspace.name}'s threads, chats and pages go. This machine's choice is in{' '}
        <Link to="/settings/$section" params={{ section: 'dictation' }} className="text-accent-fg underline underline-offset-2">
          Settings › Dictation
        </Link>
        ; the rules below can refuse an engine.
      </p>
    </>
  )
}

function projectsBy(view: WorkspaceView | undefined, rule: MatchRule): string {
  return projectCount(
    view?.projects.filter((project) => project.why.kind === 'rule' && project.why.rule.pattern === rule.pattern).length ?? 0,
  )
}

function projectsClaimed(view: WorkspaceView | undefined, claim: string): string {
  return projectCount(view?.projects.filter((project) => project.why.kind === 'claim' && project.why.rule === claim).length ?? 0)
}

function projectCount(count: number): string {
  return count === 0 ? 'no projects yet' : count === 1 ? '1 project' : `${count} projects`
}

/** An agent's model, effort and mode for new threads, chosen from what it listed when it last ran here. */
function AgentDefaultsRows({
  agents,
  preferred,
  value,
  onChange,
}: {
  agents: AgentChoice[]
  preferred?: string
  value: Record<string, AgentDefaults>
  onChange: (next: Record<string, AgentDefaults>) => void
}) {
  const [picked, setPicked] = useState<string>()
  // Opening on an agent with nothing set while another has some reads as if that one were chosen.
  const agent =
    agents.find((candidate) => candidate.id === (picked ?? preferred)) ??
    agents.find((candidate) => value[candidate.id]) ??
    agents[0]
  if (!agent) return null
  const starting = agents.find((candidate) => candidate.id === preferred)
  const modes = permissionModes(agent.modes?.available) ? agent.modes!.available : []
  const settings = startSettings(agent.settings, agent.modes?.available)
  const chosen = value[agent.id] ?? {}
  const set = (next: AgentDefaults) => {
    const rest = Object.fromEntries(Object.entries(value).filter(([id]) => id !== agent.id))
    onChange(next.mode || Object.keys(next.settings ?? {}).length > 0 ? { ...rest, [agent.id]: next } : rest)
  }
  const setSetting = (id: string, choice: string) => {
    const others = Object.fromEntries(Object.entries(chosen.settings ?? {}).filter(([kept]) => kept !== id))
    set({ ...chosen, settings: choice ? { ...others, [id]: choice } : others })
  }
  return (
    <>
      <div className={ROW}>
        <span>Model, effort and mode for</span>
        <div className="flex flex-col gap-1">
          <Select aria-label="agent whose defaults to set" value={agent.id} onChange={(event) => setPicked(event.target.value)}>
            {agents.map((candidate) => (
              <option key={candidate.id} value={candidate.id}>
                {candidate.name}
                {value[candidate.id] ? ' · set' : ''}
              </option>
            ))}
          </Select>
          {agent.id !== preferred && (
            <span className={SUB}>
              Only {agent.name}'s own. New threads start with{' '}
              {starting ? starting.name : "the project's agent, else the first installed"}: choose which under Agent, above.
            </span>
          )}
          {settings.length === 0 && modes.length === 0 && (
            <span className={SUB}>{agent.name} lists its models and modes the first time it runs here.</span>
          )}
        </div>
      </div>
      {settings.map((setting) => (
        <div key={setting.id} className={ROW}>
          <span>{settingLabel(setting)}</span>
          <Select
            aria-label={`default ${settingLabel(setting).toLowerCase()} for ${agent.name}`}
            value={chosen.settings?.[setting.id] ?? ''}
            onChange={(event) => setSetting(setting.id, event.target.value)}
          >
            <option value="">As it last ran</option>
            {setting.choices.map((choice) => (
              <option key={choice.id} value={choice.id}>
                {choice.name}
              </option>
            ))}
          </Select>
        </div>
      ))}
      {modes.length > 0 && (
        <div className={ROW}>
          <span>Mode</span>
          <Select
            aria-label={`default mode for ${agent.name}`}
            value={chosen.mode ?? ''}
            onChange={(event) => set({ ...chosen, mode: event.target.value || null })}
          >
            <option value="">As it last ran</option>
            {modes.map((mode) => (
              <option key={mode.id} value={mode.id}>
                {mode.name}
              </option>
            ))}
          </Select>
        </div>
      )}
    </>
  )
}

function PresetSelect({
  label,
  value,
  onChange,
  anyLabel = 'No default',
}: {
  label: string
  value: Preset | null
  onChange: (preset: Preset | null) => void
  anyLabel?: string
}) {
  return (
    <Select aria-label={label} value={value ?? ''} onChange={(event) => onChange((event.target.value || null) as Preset | null)}>
      <option value="">{anyLabel}</option>
      {PRESETS.map((preset) => (
        <option key={preset.id} value={preset.id}>
          {preset.label}
        </option>
      ))}
    </Select>
  )
}

/** Agents asking other agents (ADR 0120): whether they may, whom, how far an asked agent goes, how many at once, and how deep. */
function AskRules({
  mine,
  theirs,
  effect,
  onChange,
  orgName,
}: {
  mine: AskPolicy
  theirs: AskPolicy | undefined
  effect: AskPolicy
  onChange: (asks: AskPolicy) => void
  orgName: string | undefined
}) {
  const set = (next: Partial<AskPolicy>) => onChange({ ...mine, ...next })
  const accounts = useAccounts().data
  const allowed = mine.allowed !== false
  const said = (on: boolean | null | undefined, yes: string, no: string) =>
    on === undefined || on === null ? '—' : on ? yes : no
  return (
    <>
      <Rule
        name="Agents asking other agents"
        mine={
          <span
            role="radiogroup"
            aria-label="agents asking other agents"
            className="inline-flex self-start overflow-hidden rounded-sm border border-line text-xs"
          >
            {[
              { id: 'never', label: 'Never', on: !allowed, pick: () => set({ allowed: false }) },
              { id: 'allowed', label: 'Allowed', on: allowed, pick: () => set({ allowed: null }) },
            ].map((choice, index) => (
              <button
                key={choice.id}
                type="button"
                role="radio"
                aria-checked={choice.on}
                onClick={choice.pick}
                className={cx(
                  'px-2.5 py-1 max-md:min-h-11',
                  index > 0 && 'border-l border-line',
                  choice.on ? 'bg-accent-tint text-accent-fg' : 'text-fg-2 hover:bg-surface-2',
                )}
              >
                {choice.label}
              </button>
            ))}
          </span>
        }
        theirs={said(theirs?.allowed === false ? false : undefined, 'Allowed', 'Never')}
        effect={effect.allowed === false ? 'Never' : 'Allowed, as a command'}
      />
      <Rule
        name="Agents they may ask"
        mine={
          <AgentsInput
            value={mine.agents ?? null}
            onChange={(agents) => set({ agents })}
            refused={(key, account) =>
              theirs?.agents && !listAllows(theirs.agents, key, account) ? `${orgName ?? 'The org'} doesn't allow it` : undefined
            }
          />
        }
        theirs={theirs?.agents ? <AgentMarks agents={theirs.agents} accounts={accounts} /> : '—'}
        effect={
          effect.allowed === false ? (
            '—'
          ) : effect.agents ? (
            <AgentMarks agents={effect.agents} accounts={accounts} />
          ) : (
            'Any the workspace allows'
          )
        }
      />
      <Rule
        name="Most an asked agent may do"
        mine={
          <PresetSteps
            label="most an asked agent may do"
            value={mine.max_preset ?? null}
            onChange={(max_preset) => set({ max_preset })}
            refused={(preset) =>
              theirs?.max_preset && !within(preset, theirs.max_preset)
                ? `${orgName ?? 'The org'} caps it at ${PRESET_LABELS[theirs.max_preset]}`
                : undefined
            }
          />
        }
        theirs={theirs?.max_preset ? <CapText cap={theirs.max_preset} /> : '—'}
        effect={
          effect.max_preset ? (
            <span>
              <CapText cap={effect.max_preset} />, and never more than its caller
            </span>
          ) : (
            'What its caller may'
          )
        }
      />
      <Rule
        name="Asks at once, per thread"
        mine={
          <input
            type="number"
            min={1}
            max={8}
            aria-label="asks at once, per thread"
            value={mine.at_once ?? ASKS_AT_ONCE}
            onChange={(event) => {
              const at = Number(event.target.value)
              if (Number.isInteger(at) && at >= 1 && at <= 8) set({ at_once: at === ASKS_AT_ONCE ? null : at })
            }}
            className="h-7 w-14 rounded-sm border border-line bg-bg px-2 font-mono text-xs max-md:min-h-11"
          />
        }
        theirs={theirs?.at_once ?? '—'}
        effect={effect.at_once ?? ASKS_AT_ONCE}
      />
      <Rule
        name="Asked agents may ask further"
        mine={
          <Toggle
            label="asked agents may ask further"
            on={mine.further === true}
            onChange={(further) => set({ further: further ? true : null })}
          />
        }
        theirs={said(theirs?.further, 'Yes', 'No')}
        effect={effect.further === true ? 'Yes' : 'No: one level'}
      />
    </>
  )
}

/** The clouds agents may start sessions in (ADR 0217), as the daemon's backends name them. */
const CLOUDS: { key: string; name: string }[] = [{ key: 'claude', name: 'Claude Code on the web' }]
/** As `silt_workspace::CLOUD_AT_ONCE` and `CLOUD_PER_HOUR`. */
const CLOUD_AT_ONCE = 2
const CLOUD_PER_HOUR = 10

/**
 * What agents may do with sessions in a vendor's cloud (ADR 0217). Each call asks the person unless they opt the
 * workspace into unattended calls; an org can only turn things off or cap them.
 */
function CloudRules({
  mine,
  theirs,
  effect,
  onChange,
  orgName,
}: {
  mine: CloudPolicy
  theirs: CloudPolicy | undefined
  effect: CloudPolicy
  onChange: (cloud: CloudPolicy) => void
  orgName: string | undefined
}) {
  const set = (next: Partial<CloudPolicy>) => onChange({ ...mine, ...next })
  const said = (on: boolean | null | undefined, yes: string, no: string) =>
    on === undefined || on === null ? '—' : on ? yes : no
  const off = effect.allowed === false
  const orgSaysNo = (on: boolean | null | undefined) => (on === false ? `${orgName ?? 'The org'} doesn't allow it` : undefined)
  const number = (
    label: string,
    value: number | null | undefined,
    fallback: number,
    most: number,
    put: (at: number | null) => void,
  ) => (
    <input
      type="number"
      min={1}
      max={most}
      aria-label={label}
      value={value ?? fallback}
      onChange={(event) => {
        const at = Number(event.target.value)
        if (Number.isInteger(at) && at >= 1 && at <= most) put(at === fallback ? null : at)
      }}
      className="h-7 w-14 rounded-sm border border-line bg-bg px-2 font-mono text-xs max-md:min-h-11"
    />
  )
  return (
    <>
      <Rule
        name="Agents starting cloud sessions"
        mine={
          <span
            role="radiogroup"
            aria-label="agents starting cloud sessions"
            className="inline-flex self-start overflow-hidden rounded-sm border border-line text-xs"
          >
            {[
              {
                id: 'never',
                label: 'Never',
                on: mine.allowed === false,
                pick: () => set({ allowed: false }),
              },
              {
                id: 'allowed',
                label: 'Allowed',
                on: mine.allowed !== false,
                pick: () => set({ allowed: null }),
              },
            ].map((choice, index) => (
              <button
                key={choice.id}
                type="button"
                role="radio"
                aria-checked={choice.on}
                onClick={choice.pick}
                className={cx(
                  'px-2.5 py-1 max-md:min-h-11',
                  index > 0 && 'border-l border-line',
                  choice.on ? 'bg-accent-tint text-accent-fg' : 'text-fg-2 hover:bg-surface-2',
                )}
              >
                {choice.label}
              </button>
            ))}
          </span>
        }
        theirs={said(theirs?.allowed === false ? false : undefined, 'Allowed', 'Never')}
        effect={off ? 'Never' : effect.unattended ? 'Allowed, unattended' : 'Allowed, each call asks you'}
      />
      <Rule
        name="Clouds they may start"
        mine={
          <span className="flex flex-col gap-1">
            {CLOUDS.map((cloud) => {
              const on = !mine.agents || mine.agents.includes(cloud.key)
              const refused = theirs?.agents && !theirs.agents.includes(cloud.key)
              return (
                <label
                  key={cloud.key}
                  className="inline-flex items-center gap-2 text-xs"
                  title={refused ? `${orgName ?? 'The org'} doesn't allow it` : undefined}
                >
                  <input
                    type="checkbox"
                    aria-label={cloud.name}
                    checked={on && !refused}
                    disabled={Boolean(refused)}
                    onChange={(event) => {
                      const now = new Set(mine.agents ?? CLOUDS.map((each) => each.key))
                      if (event.target.checked) now.add(cloud.key)
                      else now.delete(cloud.key)
                      set({
                        agents: now.size === CLOUDS.length ? null : [...now],
                      })
                    }}
                    className="accent-[var(--accent)]"
                  />
                  {cloud.name}
                </label>
              )
            })}
          </span>
        }
        theirs={theirs?.agents ? <AgentMarks agents={theirs.agents} /> : '—'}
        effect={off ? '—' : effect.agents ? <AgentMarks agents={effect.agents} /> : 'Any'}
      />
      <Rule
        name="Without asking you"
        mine={
          <Toggle
            label="cloud calls without asking you"
            on={mine.unattended === true}
            disabled={theirs?.unattended === false}
            onChange={(unattended) => set({ unattended: unattended ? true : null })}
          />
        }
        theirs={orgSaysNo(theirs?.unattended) ? 'Never' : '—'}
        effect={off ? '—' : effect.unattended ? 'Yes, capped and recorded' : 'No: each call asks you'}
      />
      <Rule
        name="Agents of another vendor"
        mine={
          <Toggle
            label="agents of another vendor than the cloud's"
            on={mine.other_vendors === true}
            disabled={theirs?.other_vendors === false}
            onChange={(other_vendors) => set({ other_vendors: other_vendors ? true : null })}
          />
        }
        theirs={orgSaysNo(theirs?.other_vendors) ? 'Never' : '—'}
        effect={off ? '—' : effect.other_vendors ? 'Any agent' : 'Only the cloud’s own vendor’s'}
      />
      <Rule
        name="Asked agents may start them"
        mine={
          <Toggle
            label="asked agents may start cloud sessions"
            on={mine.asked === true}
            disabled={theirs?.asked === false}
            onChange={(asked) => set({ asked: asked ? true : null })}
          />
        }
        theirs={orgSaysNo(theirs?.asked) ? 'Never' : '—'}
        effect={off ? '—' : effect.asked ? 'Yes' : 'No'}
      />
      <Rule
        name="Running at once, per thread"
        mine={number('cloud sessions at once, per thread', mine.at_once, CLOUD_AT_ONCE, 8, (at_once) => set({ at_once }))}
        theirs={theirs?.at_once ?? '—'}
        effect={off ? '—' : (effect.at_once ?? CLOUD_AT_ONCE)}
      />
      <Rule
        name="Calls an hour, on this machine"
        mine={number('cloud calls an hour', mine.per_hour, CLOUD_PER_HOUR, 60, (per_hour) => set({ per_hour }))}
        theirs={theirs?.per_hour ?? '—'}
        effect={off ? '—' : (effect.per_hour ?? CLOUD_PER_HOUR)}
      />
    </>
  )
}

/** Asks a thread may have running at once when no rule says, as `silt_workspace::ASKS_AT_ONCE`. */
const ASKS_AT_ONCE = 2

function Toggle({
  label,
  on,
  onChange,
  disabled,
}: {
  label: string
  on: boolean
  onChange: (on: boolean) => void
  disabled?: boolean
}) {
  return (
    <label className={cx('inline-flex items-center gap-2 text-xs', disabled ? 'opacity-50' : 'cursor-pointer')}>
      <input
        type="checkbox"
        aria-label={label}
        checked={on}
        disabled={disabled}
        onChange={(event) => onChange(event.target.checked)}
        className="accent-[var(--accent)]"
      />
      {on ? 'on' : 'off'}
    </label>
  )
}

/** Any agent, or only those chosen, as chips with their marks (ADR 0114); with Any they show, disabled. */
function AgentsInput({
  value,
  onChange,
  refused,
}: {
  value: string[] | null
  onChange: (agents: string[] | null) => void
  refused?: (key: string, account?: string) => string | undefined
}) {
  const accounts = useAccounts().data
  const several = (accounts?.accounts ?? []).some(
    (account, _, all) => all.filter((other) => other.agent === account.agent).length > 1,
  )
  return (
    <span className="flex flex-col gap-1.5">
      <span
        role="radiogroup"
        aria-label="which agents"
        className="inline-flex self-start overflow-hidden rounded-sm border border-line text-xs"
      >
        {[
          { id: 'any', label: 'Any agent', on: value === null, pick: () => onChange(null) },
          { id: 'only', label: 'Only these', on: value !== null, pick: () => value === null && onChange([]) },
        ].map((choice, index) => (
          <button
            key={choice.id}
            type="button"
            role="radio"
            aria-checked={choice.on}
            aria-label={choice.id === 'any' ? 'any agent' : 'only these agents'}
            onClick={choice.pick}
            className={cx(
              'px-2.5 py-1 max-md:min-h-11',
              index > 0 && 'border-l border-line',
              choice.on ? 'bg-accent-tint text-accent-fg' : 'text-fg-2 hover:bg-surface-2',
            )}
          >
            {choice.label}
          </button>
        ))}
      </span>
      <AgentToggles
        label="allows"
        value={value ?? []}
        onChange={onChange}
        refused={refused}
        disabled={value === null}
        accounts={accounts}
      />
      {value !== null && value.length === 0 && (
        <span className="text-2xs text-warn-fg">No agent can start here until one is chosen</span>
      )}
      {several && value !== null && <span className={SUB}>{EVERY_ACCOUNT_SAYS}</span>}
    </span>
  )
}

function AddRule({ onAdd }: { onAdd: (rule: MatchRule) => void }) {
  const [kind, setKind] = useState<MatchRule['kind']>('remote')
  const [pattern, setPattern] = useState('')
  return (
    <form
      className="flex flex-wrap items-center gap-1.5 px-4 py-2.5"
      onSubmit={(event) => {
        event.preventDefault()
        if (!pattern.trim()) return
        onAdd({ kind, pattern: pattern.trim().replace(/\/+$/, '') } as MatchRule)
        setPattern('')
      }}
    >
      <Select aria-label="kind of rule" value={kind} onChange={(event) => setKind(event.target.value as MatchRule['kind'])}>
        <option value="remote">Remote</option>
        <option value="folder">Folder</option>
      </Select>
      <Input
        aria-label="rule"
        placeholder={kind === 'remote' ? 'github.com/acme/*' : '/home/you/work'}
        value={pattern}
        onChange={(event) => setPattern(event.target.value)}
        className="min-w-0 flex-1 font-mono text-xs"
      />
      <Button type="submit" disabled={!pattern.trim()}>
        Add rule
      </Button>
    </form>
  )
}

function AddVariable({ onAdd }: { onAdd: (name: string, value: string) => void }) {
  const [name, setName] = useState('')
  const [value, setValue] = useState('')
  return (
    <form
      className="flex flex-wrap items-center gap-1.5 px-4 py-2.5"
      onSubmit={(event) => {
        event.preventDefault()
        if (!/^[A-Za-z0-9_]+$/.test(name) || !value) return
        onAdd(name, value)
        setName('')
        setValue('')
      }}
    >
      <Input
        aria-label="variable name"
        placeholder="CLAUDE_CONFIG_DIR"
        value={name}
        onChange={(event) => setName(event.target.value)}
        className="w-48 font-mono text-xs"
      />
      <Input
        aria-label="variable value"
        placeholder="/home/you/.config/silt/work/claude"
        value={value}
        onChange={(event) => setValue(event.target.value)}
        className="min-w-0 flex-1 font-mono text-xs"
      />
      <Button type="submit" disabled={!name || !value}>
        Add variable
      </Button>
    </form>
  )
}
