import { useQuery, useQueryClient } from '@tanstack/react-query'
import { type ReactNode, useState } from 'react'
import {
  api,
  type OrgChange,
  type OrgInfo,
  type OrgPeople,
  type OrgSync,
  type PeopleChange,
  type Person,
  type Policy,
  type Preset,
  type SyncLowering,
} from '../api'
import { rulesLine } from '../rules'
import { PRESETS } from '../agentState'
import { keys, message } from '../query'
import { Button, Dialog, Icon, Input, Menu, Select, Skeleton, Tag, toast } from '../ui'
import { Link } from '@tanstack/react-router'
import { SETTINGS_HEADING } from '../settingsContext'
import { Page } from './Page'
import { AgentToggles, EngineToggles, PresetSteps, SandboxedCap } from './PolicyControls'

/** Sends an org change and refreshes what depends on it. */
function useOrgChange() {
  const queries = useQueryClient()
  return (change: OrgChange, said: string) =>
    api.orgChange(change).then(
      () => {
        toast(said, 'ok')
        void queries.invalidateQueries({ queryKey: keys.projects })
        return queries.invalidateQueries({ queryKey: keys.org })
      },
      (failure: unknown) => toast(message(failure), 'danger'),
    )
}

/**
 * What agents started in the org's projects may do, on every member's machine (ADR 0065). Members' own rules can
 * add to it, never loosen it.
 */
function OrgPolicyForm({ org }: { org: OrgInfo }) {
  const change = useOrgChange()
  const [draft, setDraft] = useState<Policy>()
  const policy = draft ?? org.policy
  const owns = org.may_change
  const set = (next: Partial<Policy>) => setDraft({ ...policy, ...next })
  return (
    <section aria-label={`${org.name}'s policy`} className="flex flex-col gap-2 rounded-md border border-line-subtle p-3">
      <div className="flex flex-wrap items-center gap-2">
        <h4 className="flex-1 font-mono text-label tracking-wider text-fg-2 uppercase">Policy</h4>
        {rulesLine(org.policy) ? (
          <span className="text-xs">{rulesLine(org.policy)}</span>
        ) : (
          <span className="text-xs text-fg-2">No rules: any agent, up to Full access</span>
        )}
      </div>
      <p className="text-xs text-fg-2">
        Applies to {org.name}'s projects on every member's machine. Members' own rules can add to it but never loosen it. Silt
        enforces it for every agent it starts; it can't stop an agent someone runs without Silt.
      </p>
      <fieldset disabled={!owns} className="grid grid-cols-1 gap-3 md:grid-cols-[200px_minmax(0,1fr)]">
        <span className="flex flex-col">
          <span>Agents</span>
          <span className="text-2xs text-fg-2">None chosen allows any; a list allows no custom agent</span>
        </span>
        <span className="flex flex-col gap-1.5">
          <AgentToggles
            label={`${org.name} allows`}
            value={policy.agents ?? []}
            onChange={(agents) => set({ agents: agents.length > 0 ? agents : null })}
            disabled={!owns}
          />
          {!policy.agents && (
            <label className="inline-flex items-center gap-1 text-xs">
              <input
                type="checkbox"
                aria-label={`${org.name} allows custom agents`}
                checked={policy.custom_agents !== false}
                onChange={(event) => set({ custom_agents: event.target.checked ? null : false })}
              />
              Custom agents from a machine's <code className="font-mono">agents.json</code>
            </label>
          )}
        </span>
        <span className="flex flex-col">
          <span>Most an agent may do without asking</span>
          <span className="text-2xs text-fg-2">Outside a sandbox: caps the preset, and the agent's own modes</span>
        </span>
        <PresetSteps
          label={`${org.name}'s most permissive preset`}
          value={policy.max_preset ?? null}
          onChange={(max_preset) => set({ max_preset })}
          disabled={!owns}
        />
        <span className="flex flex-col">
          <span>Inside Silt's sandbox</span>
          <span className="text-2xs text-fg-2">An agent's own sandbox counts as outside: Silt can't check it</span>
        </span>
        <SandboxedCap
          label={`${org.name}'s most permissive preset in Silt's sandbox`}
          policy={policy}
          onChange={(max_preset_sandboxed) => set({ max_preset_sandboxed })}
          disabled={!owns}
        />
        <label htmlFor={`${org.name}-connectors`} className="flex flex-col">
          <span>Page connectors</span>
          <span className="text-2xs text-fg-2">The connectors pages may call, by name, comma-separated; empty allows any</span>
        </label>
        <input
          id={`${org.name}-connectors`}
          aria-label={`${org.name}'s page connectors`}
          defaultValue={(policy.connectors ?? []).join(', ')}
          onBlur={(event) => {
            const named = event.target.value
              .split(',')
              .map((name) => name.trim())
              .filter(Boolean)
            set({ connectors: named.length > 0 ? named : null })
          }}
          placeholder="any"
          className="h-8 self-start rounded-sm border border-line bg-surface-1 px-2 text-xs text-fg-1"
        />
        <span className="flex flex-col">
          <span>Dictation</span>
          <span className="text-2xs text-fg-2">
            Where members' voices may go when they dictate in {org.name}'s projects; none chosen allows any
          </span>
        </span>
        <EngineToggles
          label={`${org.name} allows`}
          value={policy.dictation ?? []}
          onChange={(engines) => set({ dictation: engines.length > 0 ? engines : null })}
          disabled={!owns}
        />
        {(
          [
            ['silt_sandbox', "Silt's sandbox", 'Agents run in it, and don’t start on a machine that can’t make one'],
            ['sandbox', "Agent's own sandbox", 'Agents that can’t sandbox are refused'],
            [
              'isolated',
              "Hide other workspaces' files",
              "The sandbox also keeps agents out of Silt's data and other workspaces' folders",
            ],
            ['home_locked', 'Where threads sync', `Only to this server; never this machine only, never another`],
          ] as const
        ).map(([key, name, says]) => (
          <label key={key} className="contents">
            <span className="flex flex-col">
              <span>{name}</span>
              <span className="text-2xs text-fg-2">{says}</span>
            </span>
            <span className="inline-flex items-center gap-2 text-xs">
              <input
                type="checkbox"
                aria-label={`${org.name}: ${name}`}
                checked={Boolean(policy[key])}
                onChange={(event) => set({ [key]: event.target.checked })}
              />
              {policy[key] ? 'Required' : 'Off'}
            </span>
          </label>
        ))}
      </fieldset>
      {owns && draft && (
        <div className="flex justify-end gap-2">
          <Button variant="ghost" onClick={() => setDraft(undefined)}>
            Discard
          </Button>
          <Button
            variant="primary"
            onClick={() => void change({ change: 'policy', policy: draft }, 'Policy saved').then(() => setDraft(undefined))}
          >
            Save policy
          </Button>
        </div>
      )}
    </section>
  )
}

/** The org's name, who sees new threads, and read-only links; admins change them. */
function OrgHeader({ org }: { org: OrgInfo }) {
  const change = useOrgChange()
  const admin = org.may_change
  return (
    <div className="flex flex-wrap items-center gap-2">
      {admin ? (
        <Input
          aria-label="the org's name"
          defaultValue={org.name}
          onBlur={(event) => {
            const name = event.target.value.trim()
            if (name !== org.name) void change({ change: 'name', name }, 'Name saved')
          }}
          className="w-48 text-base font-medium"
        />
      ) : (
        <h3 className="text-base font-medium">{org.name}</h3>
      )}
      <Tag tone={admin ? 'accent' : 'neutral'}>{org.role}</Tag>
      <label className="ml-auto flex items-center gap-2 text-xs text-fg-2">
        New threads are seen by
        <Select
          aria-label={`default visibility of ${org.name}`}
          className="text-xs"
          disabled={!admin}
          value={org.default_visibility}
          onChange={(event) => void change({ change: 'default_visibility', visibility: event.target.value }, 'Default changed')}
        >
          <option value="org">everyone in the org</option>
          <option value="private">only their owner</option>
        </Select>
      </label>
      <label className="flex items-center gap-1 text-xs text-fg-2" title="Turned off, every link made until then stops for good">
        <input
          type="checkbox"
          disabled={!admin}
          checked={org.links}
          onChange={(event) =>
            void change({ change: 'links', on: event.target.checked }, event.target.checked ? 'Links allowed' : 'Links stopped')
          }
        />
        Read-only links
      </label>
    </div>
  )
}

const HEAD = 'mb-1 font-mono text-label tracking-wider text-fg-3 uppercase'

/** The remote patterns the org claims, and whether it takes other projects' threads (ADR 0172). */
function OrgClaims({ org }: { org: OrgInfo }) {
  const change = useOrgChange()
  const [adding, setAdding] = useState('')
  const admin = org.may_change
  const setClaims = (claims: string[], said: string) => change({ change: 'claims', claims }, said)
  return (
    <div className="flex flex-col gap-2">
      <h4 className={HEAD}>Patterns</h4>
      {org.claims.length === 0 && (
        <p className="text-xs text-fg-3">No patterns. {admin ? `Add one for ${org.name}'s repositories.` : ''}</p>
      )}
      <ul aria-label={`${org.name}'s claims`} className="divide-y divide-line-subtle">
        {org.claims.map((claim) => (
          <li key={claim} className="flex items-center gap-2 py-1">
            <span className="rounded-sm border border-line px-1.5 font-mono text-2xs text-fg-2">remote</span>
            <span className="min-w-0 flex-1 font-mono text-xs">{claim}</span>
            {admin && (
              <Button
                variant="ghost"
                aria-label={`stop claiming ${claim}`}
                onClick={() =>
                  void setClaims(
                    org.claims.filter((kept) => kept !== claim),
                    `Stopped claiming ${claim}`,
                  )
                }
              >
                Remove
              </Button>
            )}
          </li>
        ))}
      </ul>
      {admin && (
        <form
          className="flex items-center gap-1.5"
          onSubmit={(event) => {
            event.preventDefault()
            const pattern = adding.trim()
            if (!pattern) return
            void setClaims([...org.claims, pattern], `Claimed ${pattern}`).then(() => setAdding(''))
          }}
        >
          <Input
            aria-label="a remote pattern to claim"
            placeholder="github.com/acme/*"
            value={adding}
            onChange={(event) => setAdding(event.target.value)}
            className="w-64 font-mono text-xs"
          />
          <Button type="submit" icon="plus" disabled={!adding.trim()}>
            Add
          </Button>
        </form>
      )}
      <p className="text-xs text-fg-3">
        Clones matching these patterns belong to {org.name}'s workspace on members' machines, under its policy. Their threads sync
        only to this server.
      </p>
      <label className="flex items-start gap-2 text-xs">
        <input
          type="checkbox"
          aria-label="accept other projects' threads"
          checked={org.sync.threads && org.sync.unclaimed}
          disabled={!admin || !org.sync.threads}
          onChange={(event) => void change({ change: 'sync', sync: { ...org.sync, unclaimed: event.target.checked } }, 'Saved')}
        />
        <span className="flex flex-col">
          <span>Accept other projects' threads</span>
          <span className="text-2xs text-fg-2">
            {org.sync.threads ? 'Projects that match no pattern. Chats sync with threads.' : 'Needs threads, in Sync'}
          </span>
        </span>
      </label>
    </div>
  )
}

function OrgProjects({ org }: { org: OrgInfo }) {
  return (
    <div>
      <h4 className={HEAD}>Projects on the server</h4>
      {org.projects.length === 0 && <p className="text-xs text-fg-3">No projects yet.</p>}
      <ul className="divide-y divide-line-subtle">
        {org.projects.map((repo) => (
          <li key={repo} className="py-1">
            <span className="font-mono text-xs">{repo}</span>
          </li>
        ))}
      </ul>
    </div>
  )
}

/** The org as a member sees it: everything, read-only. */
function Org({ org }: { org: OrgInfo }) {
  return (
    <section aria-label={org.name} className="space-y-3 rounded-md border border-line bg-elevated p-4 text-sm">
      <OrgHeader org={org} />
      <OrgPolicyForm org={org} />
      <OrgSyncForm org={org} />
      <div>
        <h4 className={HEAD}>Members</h4>
        <ul aria-label={`members of ${org.name}`} className="divide-y divide-line-subtle">
          {org.members.map((member) => (
            <li key={member.user} className="flex items-center gap-2 py-1">
              <span>{member.user}</span>
              {member.role === 'admin' && <Tag>admin</Tag>}
            </li>
          ))}
        </ul>
        <p className="mt-1 text-xs text-fg-3">Everyone with an account on this server is a member.</p>
      </div>
      <OrgClaims org={org} />
      <OrgProjects org={org} />
    </section>
  )
}

const LEVELS = [
  {
    threads: false,
    name: 'Policy only',
    says: 'Machines only download the policy. No threads are stored on the server.',
  },
  {
    threads: true,
    name: 'Threads',
    says: 'Threads sync to the server. Needed for handoff between machines, merge requests and search.',
  },
] as const

/** What reaches the server beyond the policy (ADR 0172); lowering it says what goes to the trash first. */
function OrgSyncForm({ org }: { org: OrgInfo }) {
  const change = useOrgChange()
  const [lowering, setLowering] = useState<{ sync: OrgSync; going: SyncLowering; day: string }>()
  const [agreed, setAgreed] = useState(false)
  const owns = org.may_change
  const sync = org.sync
  const apply = (next: OrgSync) => void change({ change: 'sync', sync: next }, 'Sync saved')
  const set = (next: Partial<OrgSync>) => {
    const wanted = { ...sync, ...next }
    api.syncLowering(wanted).then(
      (going) => {
        if (going.threads > 0 || going.artifacts > 0 || going.agent_status) {
          setAgreed(false)
          const day = new Date(Date.now() + going.trash_days * 86_400_000).toLocaleDateString(undefined, {
            day: 'numeric',
            month: 'short',
            year: 'numeric',
          })
          setLowering({ sync: wanted, going, day })
        } else apply(wanted)
      },
      (failure: unknown) => toast(message(failure), 'danger'),
    )
  }
  const purgeDay = lowering?.day ?? ''
  const projects = lowering?.going.projects.length ?? 0
  return (
    <section aria-label="Sync" className="flex flex-col gap-2 rounded-md border border-line p-3">
      <h4 className="font-mono text-label tracking-wider text-fg-3 uppercase">Sync</h4>
      <p className="text-xs text-fg-2">
        What members' machines send to this server. By default they only download the policy. Members can keep any project on
        their own machine.
      </p>
      <div role="radiogroup" aria-label="what reaches the server" className="grid gap-2 sm:grid-cols-2">
        {LEVELS.map((level) => (
          <label
            key={level.name}
            className={`flex cursor-pointer flex-col gap-0.5 rounded-md border p-2.5 ${
              sync.threads === level.threads ? 'border-accent bg-accent-tint' : 'border-line bg-elevated'
            }`}
          >
            <span className="flex items-center gap-2 text-sm">
              <input
                type="radio"
                name={`${org.name}-sync`}
                checked={sync.threads === level.threads}
                disabled={!owns}
                onChange={() => set({ threads: level.threads })}
              />
              {level.name}
              {!level.threads && <span className="font-mono text-2xs text-fg-3">default</span>}
            </span>
            <span className="text-2xs text-fg-2">{level.says}</span>
          </label>
        ))}
      </div>
      <label className="flex items-start gap-2 text-xs">
        <input
          type="checkbox"
          aria-label="published artifacts"
          checked={sync.threads || sync.artifacts}
          disabled={!owns || sync.threads}
          onChange={(event) => set({ artifacts: event.target.checked })}
        />
        <span className="flex flex-col">
          <span>Published artifacts</span>
          <span className="text-2xs text-fg-2">
            {sync.threads
              ? 'Included with threads'
              : 'Artifacts members choose to publish, without their threads, for anyone with the link'}
          </span>
        </span>
      </label>
      <label className="flex items-start gap-2 text-xs">
        <input
          type="checkbox"
          aria-label="agent status"
          checked={sync.agent_status}
          disabled={!owns}
          onChange={(event) => set({ agent_status: event.target.checked })}
        />
        <span className="flex flex-col">
          <span>Agent status</span>
          <span className="text-2xs text-fg-2">
            Needed for phones and remote control. Includes the text of permission requests and agent questions.
          </span>
        </span>
      </label>
      <label className="flex items-start gap-2 text-xs">
        <input
          type="checkbox"
          aria-label="last seen times"
          checked={sync.last_seen}
          disabled={!owns}
          onChange={(event) => set({ last_seen: event.target.checked })}
        />
        <span className="flex flex-col">
          <span>Last seen times</span>
          <span className="text-2xs text-fg-2">When each member’s machine last connected, shown to admins</span>
        </span>
      </label>
      <Dialog
        open={Boolean(lowering)}
        onClose={() => setLowering(undefined)}
        title={lowering && !lowering.sync.threads && org.sync.threads ? 'Turn off thread sync?' : 'Lower what syncs?'}
      >
        {lowering && (
          <div className="flex flex-col gap-3 text-sm">
            {lowering.going.threads > 0 && (
              <p>
                The server will stop accepting these threads. Those already stored move to the trash and are deleted on{' '}
                <strong>{purgeDay}</strong>.
              </p>
            )}
            <ul className="flex flex-col gap-1 rounded-md bg-surface-2 p-2.5 text-xs">
              {lowering.going.threads > 0 && (
                <li>
                  {lowering.going.threads} {lowering.going.threads === 1 ? 'thread' : 'threads'} in {projects}{' '}
                  {projects === 1 ? 'project' : 'projects'}:{' '}
                  {lowering.going.projects.map(([repo, count]) => `${repo} (${count})`).join(', ')}
                </li>
              )}
              {lowering.going.artifacts > 0 && (
                <li>
                  {lowering.going.artifacts} published {lowering.going.artifacts === 1 ? 'artifact is' : 'artifacts are'} taken
                  down
                </li>
              )}
              {lowering.going.agent_status && <li>Agent status stops: phones and remote control no longer see agents</li>}
              {!lowering.sync.threads && org.sync.threads && <li>Handoff, merge requests and search stop working</li>}
            </ul>
            {lowering.going.threads > 0 && (
              <>
                <p className="text-xs text-fg-2">Turn it back on before {purgeDay} to restore them.</p>
                <label className="flex items-center gap-2 text-xs">
                  <input type="checkbox" checked={agreed} onChange={(event) => setAgreed(event.target.checked)} />I understand
                  these threads will be deleted on {purgeDay}
                </label>
              </>
            )}
            <div className="flex justify-end gap-2">
              <Button variant="ghost" onClick={() => setLowering(undefined)}>
                Cancel
              </Button>
              <Button
                variant="danger"
                disabled={lowering.going.threads > 0 && !agreed}
                onClick={() => {
                  apply(lowering.sync)
                  setLowering(undefined)
                }}
              >
                {lowering.going.threads > 0 ? 'Turn off and delete' : 'Turn off'}
              </Button>
            </div>
          </div>
        )}
      </Dialog>
    </section>
  )
}

/** The server's org: a server is one org (ADR 0172), changed by its admins. */
/** One of the org's pages, once its org has loaded. */
function OrgPage({ title, children }: { title: string; children: (org: OrgInfo) => ReactNode }) {
  const org = useQuery({ queryKey: keys.org, queryFn: () => api.org() })
  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-col gap-0.5">
        <h2 className={SETTINGS_HEADING}>{title}</h2>
        {org.data && <p className="font-mono text-xs text-fg-2">{org.data.name}</p>}
      </div>
      {org.isPending && <Skeleton className="h-24 w-full" />}
      {org.error && <p className="text-sm text-danger">{message(org.error)}</p>}
      {org.isSuccess && children(org.data)}
    </div>
  )
}

/** The server's org, as its members see it (ADR 0172). */
export function Orgs() {
  return <OrgPage title="Org">{(org) => <Org org={org} />}</OrgPage>
}

/** What new threads in the org's workspace start with on members' machines, until a member changes it (ADR 0172). */
function OrgDefaultsForm({ org }: { org: OrgInfo }) {
  const change = useOrgChange()
  const agents = useQuery({ queryKey: keys.agents, queryFn: api.agents })
  const defaults = org.defaults
  const set = (next: Partial<typeof defaults>) =>
    void change({ change: 'defaults', defaults: { ...defaults, ...next } }, 'Defaults saved')
  const presets = (label: string, value: Preset | null | undefined, onChange: (preset: Preset | null) => void) => (
    <Select
      aria-label={label}
      disabled={!org.may_change}
      value={value ?? ''}
      onChange={(event) => onChange((event.target.value || null) as Preset | null)}
      className="text-xs"
    >
      <option value="">No default</option>
      {PRESETS.map((preset) => (
        <option key={preset.id} value={preset.id}>
          {preset.label}
        </option>
      ))}
    </Select>
  )
  return (
    <section aria-label={`${org.name}'s defaults`} className="space-y-2 rounded-md border border-line p-3">
      <h4 className="font-mono text-label tracking-wider text-fg-3 uppercase">New threads start with</h4>
      <p className="text-xs text-fg-2">
        Preselected in {org.name}'s workspace on members' machines. A member can change each there, within the policy.
      </p>
      <div className="grid grid-cols-1 items-center gap-2 text-xs md:grid-cols-[180px_minmax(0,1fr)]">
        <span>Agent</span>
        <Select
          aria-label={`${org.name}'s default agent`}
          disabled={!org.may_change}
          value={defaults.agent ?? ''}
          onChange={(event) => set({ agent: event.target.value || null })}
          className="text-xs"
        >
          <option value="">The project's, else the first installed</option>
          {(agents.data?.agents ?? []).map((agent) => (
            <option key={agent.id} value={agent.id}>
              {agent.name}
            </option>
          ))}
          {defaults.agent && !(agents.data?.agents ?? []).some((agent) => agent.id === defaults.agent) && (
            <option value={defaults.agent}>{defaults.agent}</option>
          )}
        </Select>
        <span>Permissions</span>
        {presets(`${org.name}'s default permissions`, defaults.preset, (preset) => set({ preset }))}
        <span>Chats' permissions</span>
        {presets(`${org.name}'s default permissions for chats`, defaults.chats_preset, (chats_preset) => set({ chats_preset }))}
        <span>Design system</span>
        <Input
          aria-label={`${org.name}'s default design system`}
          disabled={!org.may_change}
          defaultValue={defaults.design_system ?? ''}
          placeholder="The project's, else none"
          onBlur={(event) => {
            const named = event.target.value.trim() || null
            if (named !== (defaults.design_system ?? null)) set({ design_system: named })
          }}
          className="text-xs"
        />
      </div>
    </section>
  )
}

/** Settings › the org › Policy, for its admins. */
export function OrgPolicyPage() {
  return (
    <OrgPage title="Policy">
      {(org) => (
        <section aria-label={org.name} className="space-y-3 rounded-md border border-line bg-elevated p-4 text-sm">
          <OrgHeader org={org} />
          <OrgDefaultsForm org={org} />
          <OrgPolicyForm org={org} />
        </section>
      )}
    </OrgPage>
  )
}

/** Settings › the org › Claimed projects, for its admins. */
export function OrgClaimsPage() {
  return (
    <OrgPage title="Claimed projects">
      {(org) => (
        <section
          aria-label={`${org.name}'s claimed projects`}
          className="space-y-4 rounded-md border border-line bg-elevated p-4 text-sm"
        >
          <OrgClaims org={org} />
          <OrgProjects org={org} />
        </section>
      )}
    </OrgPage>
  )
}

/** Settings › the org › Sync, for its admins. */
export function OrgSyncPage() {
  return <OrgPage title="Sync">{(org) => <OrgSyncForm org={org} />}</OrgPage>
}

/** Settings › the org › Members, for its admins. */
export function OrgMembersPage() {
  return <OrgPage title="Members">{(org) => <People org={org} />}</OrgPage>
}

/** The org in a plain page of the shell, until it's drawn as its board (ADR 0039). */
export function OrgsRoute() {
  return (
    <Page width="wide">
      <Orgs />
    </Page>
  )
}

const DAY_MS = 86_400_000

function when(ms: number): string {
  return new Date(ms).toLocaleDateString(undefined, { day: 'numeric', month: 'short' })
}

/** When a machine was last seen: the time today, else the day. */
function seenAt(ms: number, now: number): string {
  return now - ms < DAY_MS && new Date(ms).getDate() === new Date(now).getDate()
    ? new Date(ms).toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' })
    : when(ms)
}

function counted(count: number, one: string, many: string): string {
  return `${count} ${count === 1 ? one : many}`
}

/** A person's machines, by whether each runs the org's current policy. */
function policyState(person: Person, policyMs: number): { text: string; behind: boolean } {
  if (person.disabled) return { text: 'Signed out', behind: false }
  if (person.machines.length === 0) return { text: 'Not signed in yet', behind: false }
  const behind = person.machines.filter((machine) => (machine.policy_ms ?? -1) < policyMs).length
  return behind === 0 ? { text: 'Up to date', behind: false } : { text: `${behind} not up to date`, behind: true }
}

/** The org's people, its invite links and its former members, for its admins (ADR 0172). */
function People({ org }: { org: OrgInfo }) {
  const queries = useQueryClient()
  const people = useQuery({ queryKey: keys.people, queryFn: api.people })
  const [now] = useState(() => Date.now())
  const [link, setLink] = useState<string>()
  const [password, setPassword] = useState<{ user: string; password: string }>()
  const [removing, setRemoving] = useState<string>()
  const [open, setOpen] = useState<string>()
  const [days, setDays] = useState(7)
  const [admin, setAdmin] = useState(false)
  const send = (change: PeopleChange, said: string) =>
    api.peopleChange(change).then(
      (reply) => {
        void queries.invalidateQueries({ queryKey: keys.org })
        if (reply.link) setLink(reply.link)
        if (reply.password && 'user' in change) setPassword({ user: change.user, password: reply.password })
        if (!reply.link && !reply.password) toast(said, 'ok')
      },
      (failure: unknown) => toast(message(failure), 'danger'),
    )
  if (people.isPending) return <Skeleton className="h-40 w-full" />
  if (people.error) return <p className="text-sm text-danger">{message(people.error)}</p>
  const data: OrgPeople = people.data
  const machines = data.people.flatMap((person) => person.machines)
  const current = machines.filter((machine) => (machine.policy_ms ?? -1) >= data.policy_ms).length
  return (
    <div className="flex flex-col gap-5 text-sm">
      <p className="text-xs text-fg-2">{org.name}'s policy applies on every machine its members sign in from.</p>

      <section aria-label="Invite links" className="flex flex-col gap-2">
        <h3 className="text-sm font-medium">Invite links</h3>
        {data.invites.length === 0 && (
          <p className="text-xs text-fg-3">No invite links. A link makes an account and adds the person to {org.name}.</p>
        )}
        <ul className="divide-y divide-line-subtle rounded-md border border-line bg-elevated empty:hidden">
          {data.invites.map((invite) => (
            <li key={invite.id} className="flex flex-wrap items-center gap-2 px-3 py-2">
              <span className="font-mono text-xs">signup?invite=…{invite.hint}</span>
              {invite.admin && <Tag tone="accent">admin</Tag>}
              <span className="flex-1 text-2xs text-fg-2">
                Expires in {counted(Math.max(1, Math.ceil((invite.expires_ms - now) / DAY_MS)), 'day', 'days')}
                {invite.created_by ? ` · created by ${invite.created_by}` : ''}
              </span>
              <Button
                variant="ghost"
                aria-label={`revoke the invite …${invite.hint}`}
                onClick={() => void send({ change: 'revoke_invite', id: invite.id }, 'Invite revoked')}
              >
                Revoke
              </Button>
            </li>
          ))}
        </ul>
        <div className="flex flex-wrap items-center gap-2 text-xs">
          <label className="flex items-center gap-1.5">
            Expires after
            <Select aria-label="invite expires after" value={days} onChange={(event) => setDays(Number(event.target.value))}>
              <option value={1}>1 day</option>
              <option value={7}>7 days</option>
              <option value={30}>30 days</option>
            </Select>
          </label>
          <label className="flex items-center gap-1.5">
            <input type="checkbox" checked={admin} onChange={(event) => setAdmin(event.target.checked)} />
            Admin
          </label>
          <Button icon="plus" onClick={() => void send({ change: 'invite', days, admin }, 'Invite made')}>
            Create link
          </Button>
        </div>
      </section>

      <section aria-label="People" className="flex flex-col gap-2">
        <div className="flex flex-wrap items-baseline gap-2">
          <h3 className="text-sm font-medium">People</h3>
          <span className="text-2xs text-fg-2">
            {data.policy_ms > 0 ? `Policy updated ${when(data.policy_ms)}` : 'No policy set yet'}
            {machines.length > 0 && ` · ${current} of ${counted(machines.length, 'machine', 'machines')} up to date`}
          </span>
        </div>
        {data.people.length === 1 && <p className="text-xs text-fg-3">No other members. Create an invite link to add people.</p>}
        <ul className="divide-y divide-line-subtle rounded-md border border-line bg-elevated">
          {data.people.map((person) => {
            const state = policyState(person, data.policy_ms)
            const role = person.disabled ? 'disabled' : person.role
            const isOpen = open === person.user
            return (
              <li key={person.user} aria-label={person.user} className="flex flex-col gap-1.5 px-3 py-2">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="flex min-w-0 flex-1 flex-col">
                    <span className="truncate">{person.display_name ?? person.user}</span>
                    <span className="font-mono text-2xs text-fg-2">
                      {person.user}
                      {person.you ? ' · you' : ''}
                    </span>
                  </span>
                  <Tag tone={role === 'admin' ? 'accent' : role === 'disabled' ? 'danger' : 'neutral'}>{role}</Tag>
                  <button
                    type="button"
                    aria-expanded={isOpen}
                    disabled={person.machines.length === 0}
                    onClick={() => setOpen(isOpen ? undefined : person.user)}
                    className="flex flex-col items-end text-2xs text-fg-2 enabled:hover:text-fg-1"
                  >
                    <span>{person.machines.length === 0 ? '—' : counted(person.machines.length, 'machine', 'machines')}</span>
                    <span className={state.behind ? 'text-warn-fg' : undefined}>{state.text}</span>
                  </button>
                  {!person.you && (
                    <Menu
                      label={`what to do with ${person.user}`}
                      trigger={<Icon name="more" className="h-4 w-4" />}
                      items={[
                        person.role === 'admin'
                          ? {
                              label: 'Remove admin',
                              onSelect: () =>
                                void send({ change: 'role', user: person.user, admin: false }, 'No longer an admin'),
                            }
                          : {
                              label: 'Make admin',
                              onSelect: () => void send({ change: 'role', user: person.user, admin: true }, 'Now an admin'),
                            },
                        {
                          label: 'Reset password…',
                          onSelect: () => void send({ change: 'reset_password', user: person.user }, 'Password reset'),
                        },
                        {
                          label: 'Sign out everywhere',
                          onSelect: () => void send({ change: 'sign_out', user: person.user }, `${person.user} is signed out`),
                        },
                        {
                          label: person.disabled ? 'Enable account' : 'Disable account',
                          onSelect: () =>
                            void send(
                              { change: 'disable', user: person.user, disabled: !person.disabled },
                              person.disabled ? 'Account enabled' : 'Account disabled',
                            ),
                        },
                        { label: `Remove from ${org.name}…`, divided: true, onSelect: () => setRemoving(person.user) },
                      ]}
                    />
                  )}
                </div>
                {isOpen && (
                  <ul aria-label={`${person.user}'s machines`} className="flex flex-col gap-1 pl-2">
                    {person.machines.map((machine) => {
                      const upToDate = (machine.policy_ms ?? -1) >= data.policy_ms
                      return (
                        <li key={machine.name} className="flex flex-wrap items-center gap-2 text-xs">
                          <span className="font-mono">{machine.name}</span>
                          {machine.last_seen_ms !== null && (
                            <span className="text-2xs text-fg-2">last seen {seenAt(machine.last_seen_ms, now)}</span>
                          )}
                          <Tag tone={upToDate ? 'ok' : 'warn'}>
                            {upToDate
                              ? 'up to date'
                              : machine.policy_ms === null
                                ? 'no policy yet'
                                : `policy of ${when(machine.policy_ms)}`}
                          </Tag>
                        </li>
                      )
                    })}
                  </ul>
                )}
              </li>
            )
          })}
        </ul>
        <p className="text-2xs text-fg-3">
          Last seen times are {data.last_seen ? 'shown to admins' : 'hidden'}.{' '}
          <Link to="/settings/$section" params={{ section: 'org-sync' }} className="text-accent-fg hover:text-fg-1">
            Change in Sync
          </Link>
        </p>
      </section>

      {data.former.length > 0 && (
        <section aria-label="Former members" className="flex flex-col gap-1">
          <h3 className="text-sm font-medium">Former members</h3>
          <ul className="divide-y divide-line-subtle">
            {data.former.map((former) => (
              <li key={former.user} className="flex items-center gap-2 py-1 text-xs">
                <span>{former.user}</span>
                <span className="text-2xs text-fg-2">
                  {former.removed_by
                    ? `Removed by ${former.removed_by} on ${when(former.at_ms)}`
                    : `Left on ${when(former.at_ms)}`}
                </span>
              </li>
            ))}
          </ul>
        </section>
      )}

      <Dialog open={Boolean(link)} onClose={() => setLink(undefined)} title="Invite link">
        <div className="flex flex-col gap-3 text-sm">
          <p className="text-xs text-fg-2">It's shown once. Send it to one person: it makes their account and signs them in.</p>
          <code className="rounded-md bg-surface-2 p-2 font-mono text-xs break-all">{link}</code>
          <div className="flex justify-end gap-2">
            <Button
              onClick={() =>
                void navigator.clipboard.writeText(link ?? '').then(
                  () => toast('Link copied', 'ok'),
                  () => toast("Couldn't copy; select it instead", 'danger'),
                )
              }
            >
              Copy
            </Button>
            <Button variant="ghost" onClick={() => setLink(undefined)}>
              Done
            </Button>
          </div>
        </div>
      </Dialog>
      <Dialog open={Boolean(password)} onClose={() => setPassword(undefined)} title={`${password?.user}'s new password`}>
        <div className="flex flex-col gap-3 text-sm">
          <p className="text-xs text-fg-2">It's shown once. Their old password no longer works; their devices stay signed in.</p>
          <code className="rounded-md bg-surface-2 p-2 font-mono text-xs break-all">{password?.password}</code>
          <div className="flex justify-end">
            <Button variant="ghost" onClick={() => setPassword(undefined)}>
              Done
            </Button>
          </div>
        </div>
      </Dialog>
      <Dialog open={Boolean(removing)} onClose={() => setRemoving(undefined)} title={`Remove ${removing} from ${org.name}?`}>
        <div className="flex flex-col gap-3 text-sm">
          <p>
            {removing}'s devices and browsers are signed out, and their machines stop applying {org.name}'s policy. What they
            synced stays on the server.
          </p>
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => setRemoving(undefined)}>
              Cancel
            </Button>
            <Button
              variant="danger"
              onClick={() => {
                if (removing) void send({ change: 'remove', user: removing }, `${removing} removed`)
                setRemoving(undefined)
              }}
            >
              Remove
            </Button>
          </div>
        </div>
      </Dialog>
    </div>
  )
}
