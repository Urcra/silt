import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Link, useParams } from '@tanstack/react-router'
import { type ReactNode, useState } from 'react'
import { DEFAULT_PRESETS } from '../agentState'
import { PermissionChip } from './AgentPickers'
import { api, type ChatSettings, type SignIn, type Workspace } from '../api'
import { keys, message } from '../query'
import { agoWithSuffix } from '../time'
import { useNow } from '../now'
import { hosted, serverName } from '../served'
import { Button, Dot, EmptyState, Input, Tag, cx, toast } from '../ui'
import { Devices } from './Devices'
import { inDesktop } from '../desktop'
import { MachinesSettings } from './Machines'
import { LocalModelsSettings } from './LocalModels'
import { DictationSettings } from './Dictation'
import { NotificationBanner, NotificationSettings } from './Inbox'
import { OrgClaimsPage, OrgMembersPage, OrgPolicyPage, OrgSyncPage, Orgs } from './Orgs'
import { InSettings, SETTINGS_HEADING } from '../settingsContext'
import { Page } from './Page'
import { DesignSystemsSettings } from './DesignSystems'
import { TextLayoutSettings } from './TextLayout'
import { ThemeSettings } from './Themes'
import { AddProjectPage, Projects } from './Projects'
import { UpdatesSettings } from './Updates'
import { DaemonsSettings } from './Daemons'
import { NetworkSettingsSection } from './Network'
import { MemorySettings } from './Memory'
import { StorageSettings } from './Storage'
import { LogsSettings } from './Logs'
import { WorkspacesSettings } from './Workspaces'
import { AgentAccountsSettings } from './AgentAccounts'
import { PluginsSettings } from './Plugins'
import { AutoSettings } from './AutoSettings'
import { ResearchSettings } from './ResearchSettings'
import { UsageSettings } from './UsageSettings'

const GROUPS: { label: string; sections: { id: string; label: string }[] }[] = [
  {
    label: 'Workspace',
    sections: [
      ...(hosted() ? [] : [{ id: 'workspaces', label: 'Workspaces' }]),
      ...(hosted() ? [] : [{ id: 'plugins', label: 'Plugins' }]),
      ...(hosted() ? [] : [{ id: 'auto', label: 'Auto' }]),
      ...(hosted() ? [] : [{ id: 'research', label: 'Research' }]),
      { id: 'projects', label: 'Projects' },
      { id: 'orgs', label: 'Org' },
      ...(hosted() ? [] : [{ id: 'design-systems', label: 'Design systems' }]),
    ],
  },
  {
    label: 'You',
    sections: [
      { id: 'devices', label: 'Devices and sync' },
      ...(hosted() ? [] : [{ id: 'agent-accounts', label: 'Agent accounts' }]),
      ...(inDesktop() ? [{ id: 'machines', label: 'Machines' }] : []),
      ...(hosted() ? [] : [{ id: 'chats', label: 'Chats' }]),
      ...(hosted() ? [] : [{ id: 'memory', label: 'Memory' }]),
      ...(hosted() ? [] : [{ id: 'models', label: 'Local models' }]),
      ...(hosted() ? [] : [{ id: 'dictation', label: 'Dictation' }]),
      { id: 'notifications', label: 'Notifications' },
      { id: 'appearance', label: 'Appearance' },
      { id: 'text', label: 'Text and layout' },
      ...(hosted() ? [] : [{ id: 'update', label: 'Updates' }]),
      ...(hosted() ? [] : [{ id: 'daemons', label: 'Daemons' }]),
      ...(hosted() ? [] : [{ id: 'network', label: 'Network' }]),
      { id: 'usage', label: 'Usage' },
      ...(hosted() ? [] : [{ id: 'storage', label: 'Storage' }]),
      ...(hosted() ? [] : [{ id: 'logs', label: 'Logs' }]),
    ],
  },
]

const SECTIONS = GROUPS.flatMap((group) => group.sections)

/** The org's own group, for its admins, in place of the Org page (ADR 0172). */
const ORG_SECTIONS = [
  { id: 'org-members', label: 'Members' },
  { id: 'org-policy', label: 'Policy' },
  { id: 'org-claims', label: 'Claimed projects' },
  { id: 'org-sync', label: 'Sync' },
]

/** The settings' groups: with the org's own for its admins. */
function useGroups(): typeof GROUPS {
  const org = useQuery({ queryKey: keys.org, queryFn: () => api.org(), enabled: !hosted(), retry: false })
  // Signed out of the server, or no longer in its org, the group goes, whatever was cached.
  if (hosted() || org.isError || !org.data?.may_change) return GROUPS
  const [workspace, ...rest] = GROUPS
  return [
    { ...workspace!, sections: workspace!.sections.filter((section) => section.id !== 'orgs') },
    { label: org.data.name, sections: ORG_SECTIONS },
    ...rest,
  ]
}

/** The servers this machine syncs with, and how to add one (ADR 0032). */
function Sync() {
  const status = useQuery({ queryKey: keys.status, queryFn: api.status, enabled: !hosted() })
  const workspaces = useQuery({ queryKey: keys.workspaces, queryFn: api.workspaces, enabled: !hosted() })
  const servers = status.data?.servers ?? []
  return (
    <section aria-label="Sync" className="flex flex-col gap-3">
      <h2 className={SETTINGS_HEADING}>Sync</h2>
      {servers.length === 0 && (
        <EmptyState title="Threads stay on this machine">
          Sign in to a server to hand threads off and share them:{' '}
          <code className="font-mono">silt auth login --server &lt;url&gt;</code>
        </EmptyState>
      )}
      {servers.length > 0 && (
        <ul className="overflow-hidden rounded-md border border-line bg-elevated">
          {servers.map((server) => (
            <ServerRow
              key={server.url}
              server={server}
              bound={(workspaces.data?.workspaces ?? [])
                .map((shown) => shown.workspace)
                .filter((workspace) => workspace.server?.url === server.url)}
            />
          ))}
        </ul>
      )}
      <p className="text-xs text-fg-2">
        Another server: <code className="font-mono">silt auth login --server &lt;url&gt;</code>. Threads kept only on this machine
        go to a server with <code className="font-mono">silt send</code>. A paused server keeps your sign-in;{' '}
        <code className="font-mono">silt auth pause</code> and <code className="font-mono">silt auth resume</code> do the same in
        a terminal.
      </p>
    </section>
  )
}

/** One server signed in to: how its sync goes, and Pause or Resume (ADR 0237). */
function ServerRow({ server, bound }: { server: SignIn; bound: Workspace[] }) {
  const queries = useQueryClient()
  const [busy, setBusy] = useState(false)
  const [failed, setFailed] = useState<string>()
  const now = useNow()
  const paused = server.paused_ms != null
  const toggle = () => {
    setBusy(true)
    setFailed(undefined)
    api.pauseServer(server.url, !paused).then(
      () => {
        setBusy(false)
        void queries.invalidateQueries({ queryKey: keys.status })
        void queries.invalidateQueries({ queryKey: keys.threads })
      },
      (failure: unknown) => {
        setBusy(false)
        setFailed(`Couldn't ${paused ? 'resume' : 'pause'} it: ${message(failure)}`)
      },
    )
  }
  const org = bound.find((workspace) => workspace.org)
  const threads = server.threads === 1 ? 'Its thread keeps' : `Its ${server.threads} threads keep`
  const why = failed
    ? failed
    : paused
      ? `Silt sends it nothing and asks it nothing. ${server.threads > 0 ? `${threads} recording here and catch up` : 'Threads keep recording here and sync'} when you resume.${org ? ` ${org.name}'s rules still apply.` : ''}`
      : server.sync_error
        ? `${sentence(server.sync_error)}. Pause it to stop trying until that's fixed.`
        : null
  const failing = Boolean(failed || (!paused && server.sync_error))
  return (
    <li className="flex flex-col gap-1.5 border-b border-line-subtle px-4 py-3 text-sm last:border-b-0">
      <div className="flex flex-wrap items-center gap-2">
        <Dot tone={paused ? 'idle' : server.sync_error ? 'danger' : 'ok'} />
        <span className="font-medium">{serverName(server.url)}</span>
        <span className="font-mono text-2xs text-fg-2">
          {[server.name, `signed in as ${server.user}`, ...bound.map((workspace) => workspace.name)].join(' · ')}
        </span>
        {paused && <Tag>paused</Tag>}
        <span className="ml-auto flex items-center gap-2">
          <span className={cx('text-xs', !paused && server.sync_error ? 'text-danger' : 'text-fg-2')}>
            {paused ? `paused ${agoWithSuffix(server.paused_ms!, now)}` : server.sync_error ? "can't sync" : 'syncing'}
          </span>
          <Button
            size="sm"
            variant={paused ? 'primary' : 'secondary'}
            icon={paused ? 'play' : 'pause'}
            disabled={busy}
            aria-label={`${paused ? 'Resume' : 'Pause'} ${serverName(server.url)}`}
            onClick={toggle}
          >
            {busy ? (paused ? 'Resuming…' : 'Pausing…') : paused ? 'Resume' : 'Pause'}
          </Button>
        </span>
      </div>
      {why && <p className={cx('pl-4 text-xs', failing ? 'text-danger' : 'text-fg-2')}>{why}</p>}
    </li>
  )
}

/** An error as the daemon says it, as a sentence's start. */
function sentence(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1)
}

/** Where this machine keeps chats' folders, and what a new chat may do without asking (ADR 0059). */
function Chats() {
  const queries = useQueryClient()
  const settings = useQuery({ queryKey: keys.chatSettings, queryFn: api.chatSettings })
  const [dir, setDir] = useState<string>()
  const [error, setError] = useState<string>()
  const save = (next: ChatSettings) => {
    setError(undefined)
    api.setChatSettings(next).then(
      () => {
        void queries.invalidateQueries({ queryKey: keys.chatSettings })
        toast('Chat settings saved', 'ok')
      },
      (failure: unknown) => setError(message(failure)),
    )
  }
  const current = settings.data
  const shownDir = dir ?? current?.dir ?? ''
  return (
    <section aria-label="Chats" className="flex flex-col gap-3">
      <h2 className={SETTINGS_HEADING}>Chats</h2>
      <p className="text-sm text-fg-2">
        A chat is a thread outside any project, for questions and research. Each one works in a folder of its own, is private to
        you, and goes to your other devices like any thread.
      </p>
      {current && (
        <>
          <div className="flex flex-col gap-1.5 text-sm">
            <span className="font-medium">Default permissions</span>
            <span className="text-xs text-fg-2">
              A chat's folder holds only what its agent wrote there, so chats start with full access.
            </span>
            <span>
              <PermissionChip
                ghost={false}
                label="default permissions for chats"
                value={current.preset}
                onChange={(preset) => save({ ...current, preset })}
                presets={DEFAULT_PRESETS}
              />
            </span>
            <span className="text-xs text-fg-3">
              Auto uses the agent&apos;s own auto mode; for an agent without one, Silt checks its commands, as{' '}
              <Link to="/settings/$section" params={{ section: 'auto' }} className="text-accent-fg hover:text-fg-1">
                Settings › Auto
              </Link>{' '}
              says.
            </span>
          </div>
          <form
            className="flex flex-col gap-1.5 text-sm"
            onSubmit={(event) => {
              event.preventDefault()
              save({ ...current, dir: shownDir.trim() || null })
            }}
          >
            <span className="font-medium">Folder</span>
            <span className="text-xs text-fg-2">
              Where new chats' folders go. Left empty, they stay in Silt's data directory, out of sight.
            </span>
            <span className="flex gap-1.5">
              <Input
                aria-label="chats folder"
                placeholder="~/.local/share/silt/chats"
                value={shownDir}
                onChange={(event) => setDir(event.target.value)}
                className="min-w-0 flex-1 font-mono text-xs"
              />
              <Button type="submit">Save</Button>
            </span>
          </form>
        </>
      )}
      {error && <p className="text-xs text-danger">{error}</p>}
    </section>
  )
}

function Appearance() {
  return (
    <section aria-label="Appearance" className="flex flex-col gap-3">
      <ThemeSettings />
      {!hosted() && (
        <p className="pt-4 text-xs text-fg-2">
          The MCP servers artifact pages may call are in{' '}
          <Link to="/settings/$section" params={{ section: 'plugins' }} className="text-accent-fg hover:text-fg-1">
            Settings › Plugins › MCP servers
          </Link>
          .
        </p>
      )}
    </section>
  )
}

function Notifications() {
  return (
    <section aria-label="Notifications" className="flex flex-col gap-3">
      <h2 className={SETTINGS_HEADING}>Notifications</h2>
      <NotificationBanner />
      <NotificationSettings />
    </section>
  )
}

/** One page for what was Projects, Devices and Orgs, and the rest of the settings (ADR 0044). */
export function Settings() {
  const { section } = useParams({ strict: false }) as { section?: string }
  const groups = useGroups()
  const sections = groups.flatMap((group) => group.sections)
  const orgAdmin = sections.some((candidate) => candidate.id === 'org-members')
  // Sync is part of Devices and sync; its old address still lands there. An admin's Org is their org's Members.
  const chosen =
    section === 'add'
      ? 'projects'
      : section === 'sync'
        ? 'devices'
        : section === 'orgs' && orgAdmin
          ? 'org-members'
          : (sections.find((candidate) => candidate.id === section)?.id ??
            (SECTIONS.some((candidate) => candidate.id === section) ? section! : 'projects'))
  const status = useQuery({ queryKey: keys.status, queryFn: api.status, enabled: !hosted() })
  const signIn = status.data?.servers?.[0]
  const bodies: Record<string, ReactNode> = {
    projects: section === 'add' ? <AddProjectPage /> : <Projects />,
    devices: <Devices>{!hosted() && <Sync />}</Devices>,
    machines: <MachinesSettings />,
    orgs: <Orgs />,
    'org-members': <OrgMembersPage />,
    'org-policy': <OrgPolicyPage />,
    'org-claims': <OrgClaimsPage />,
    'org-sync': <OrgSyncPage />,
    notifications: <Notifications />,
    chats: <Chats />,
    models: <LocalModelsSettings />,
    dictation: <DictationSettings />,
    workspaces: <WorkspacesSettings />,
    'agent-accounts': <AgentAccountsSettings />,
    plugins: <PluginsSettings />,
    auto: <AutoSettings />,
    research: <ResearchSettings />,
    appearance: <Appearance />,
    text: <TextLayoutSettings />,
    update: <UpdatesSettings />,
    daemons: <DaemonsSettings />,
    network: <NetworkSettingsSection />,
    usage: <UsageSettings />,
    storage: <StorageSettings />,
    logs: <LogsSettings />,
    memory: <MemorySettings />,
    'design-systems': <DesignSystemsSettings />,
  }
  return (
    <Page
      title="Settings"
      meta={signIn ? `${signIn.user} on ${serverName(signIn.url)}` : hosted() ? undefined : 'this machine'}
      label="settings"
    >
      <div className="flex flex-col gap-6 md:flex-row md:gap-10">
        <nav aria-label="settings" className="flex flex-col gap-px md:w-[184px] md:shrink-0">
          {groups.map((group) => (
            <div key={group.label} className="flex flex-col gap-px">
              <p className="px-2.5 pt-2.5 pb-1.5 font-mono text-2xs tracking-[0.14em] text-fg-2 uppercase">{group.label}</p>
              {group.sections.map((candidate) => (
                <Link
                  key={candidate.id}
                  to="/settings/$section"
                  params={{ section: candidate.id }}
                  aria-current={candidate.id === chosen ? 'page' : undefined}
                  className={cx(
                    'rounded-md px-2.5 py-1.5 max-md:min-h-11',
                    candidate.id === chosen
                      ? 'bg-accent-tint font-medium text-fg-1 shadow-[inset_2px_0_0_var(--accent)]'
                      : 'text-fg-2 hover:bg-surface-2 hover:text-fg-1',
                  )}
                >
                  {candidate.label}
                </Link>
              ))}
            </div>
          ))}
        </nav>
        <div className={cx('min-w-0 flex-1', chosen === 'usage' ? 'md:max-w-[920px]' : 'md:max-w-[760px]')}>
          <InSettings.Provider value>{bodies[chosen]}</InSettings.Provider>
        </div>
      </div>
    </Page>
  )
}
