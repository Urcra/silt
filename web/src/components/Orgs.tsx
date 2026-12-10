import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { api, type OrgChange, type OrgInfo, type OrgSync, type Policy, type SyncLowering } from '../api'
import { rulesLine } from '../rules'
import { keys, message } from '../query'
import { Button, Dialog, Input, Select, Skeleton, Tag, toast } from '../ui'
import { SETTINGS_HEADING } from '../settingsContext'
import { Page } from './Page'
import { AgentToggles, PresetSteps, SandboxedCap } from './PolicyControls'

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

function Org({ org }: { org: OrgInfo }) {
  const change = useOrgChange()
  const admin = org.may_change
  return (
    <section aria-label={org.name} className="space-y-3 rounded-md border border-line bg-elevated p-4 text-sm">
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
        <label
          className="flex items-center gap-1 text-xs text-fg-2"
          title="Turned off, every link made until then stops for good"
        >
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

      <OrgPolicyForm org={org} />

      <OrgSyncForm org={org} />

      <div>
        <h4 className="mb-1 font-mono text-label tracking-wider text-fg-3 uppercase">Members</h4>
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

      <div>
        <h4 className="mb-1 font-mono text-label tracking-wider text-fg-3 uppercase">Claimed projects</h4>
        {org.claims.length === 0 && <p className="text-xs text-fg-3">None claimed.</p>}
        <ul aria-label={`${org.name}'s claims`} className="divide-y divide-line-subtle">
          {org.claims.map((claim) => (
            <li key={claim} className="py-1">
              <span className="font-mono text-xs">{claim}</span>
            </li>
          ))}
        </ul>
        <p className="mt-1 text-xs text-fg-3">
          Members' clones of a matching project are in {org.name}'s workspace, under its policy.
          {org.may_change && (
            <>
              {' '}
              Claim with <code className="font-mono">silt org claim github.com/acme/*</code>.
            </>
          )}
        </p>
      </div>

      <div>
        <h4 className="mb-1 font-mono text-label tracking-wider text-fg-3 uppercase">Projects</h4>
        {org.projects.length === 0 && <p className="text-xs text-fg-3">No projects yet.</p>}
        <ul className="divide-y divide-line-subtle">
          {org.projects.map((repo) => (
            <li key={repo} className="py-1">
              <span className="font-mono text-xs">{repo}</span>
            </li>
          ))}
        </ul>
      </div>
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
        if (going.threads > 0 || going.agent_status) {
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
          aria-label="projects outside the claims"
          checked={sync.threads && sync.unclaimed}
          disabled={!owns || !sync.threads}
          onChange={(event) => set({ unclaimed: event.target.checked })}
        />
        <span className="flex flex-col">
          <span>Projects outside the claims</span>
          <span className="text-2xs text-fg-2">
            {sync.threads ? 'Threads of projects the org doesn’t claim. Chats sync with threads.' : 'Needs threads'}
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
export function Orgs() {
  const org = useQuery({ queryKey: keys.org, queryFn: () => api.org() })
  return (
    <div className="flex flex-col gap-4">
      <h2 className={SETTINGS_HEADING}>Org</h2>
      {org.isPending && <Skeleton className="h-24 w-full" />}
      {org.error && <p className="text-sm text-danger">{message(org.error)}</p>}
      {org.isSuccess && <Org org={org.data} />}
    </div>
  )
}

/** The org in a plain page of the shell, until it's drawn as its board (ADR 0039). */
export function OrgsRoute() {
  return (
    <Page width="wide">
      <Orgs />
    </Page>
  )
}
