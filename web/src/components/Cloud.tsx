// Cloud sessions, started through the person's own CLI on the machine
// serving the app: Claude Code's, which Silt also steers (ADR 0040),
// Antigravity's Remote Agents (ADR 0216), and Codex Cloud threads, which
// Silt records and steers (ADR 0218).

import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { api, type CloudLaunch, type ThreadSummary } from '../api'
import { AGENT_NAME, type CloudChoice, codexCloudHere } from '../cloud'
import { useNow } from '../now'
import { projectName } from '../projects'
import { keys, message } from '../query'
import { hosted } from '../served'
import { ago } from '../time'
import { Button, Dot, Icon, Spinner, toast } from '../ui'
import { CHIP, ChipSelect } from './ChipSelect'
import { ComposerBox } from './Composer'

/** The chips beside Cloud: whose cloud, for Antigravity the remote project, and for Codex a saved environment. Codex is offered where it's installed. */
export function CloudPicker({
  value,
  onChange,
  codex = false,
}: {
  value: CloudChoice
  onChange: (next: CloudChoice) => void
  codex?: boolean
}) {
  return (
    <>
      <ChipSelect
        label="cloud"
        prefix="on"
        value={value.on}
        onChange={(on) =>
          onChange({
            ...value,
            on: on === 'antigravity' || on === 'codex' ? on : 'claude',
          })
        }
        options={[
          { id: 'claude', name: 'Claude Code' },
          { id: 'antigravity', name: 'Antigravity' },
          ...(codex || value.on === 'codex' ? [{ id: 'codex', name: 'Codex' }] : []),
        ]}
      />
      {value.on === 'codex' && (
        <label className={CHIP} title="A saved Codex Cloud environment's id; without one, Codex uses the clone's GitHub origin">
          <span className="text-fg-2">environment</span>
          <input
            value={value.environment}
            onChange={(event) => onChange({ ...value, environment: event.target.value })}
            placeholder="optional"
            aria-label="Codex Cloud environment"
            className="w-28 bg-transparent font-mono text-xs text-fg-1 placeholder:text-fg-3 focus:outline-none"
          />
        </label>
      )}
      {value.on === 'antigravity' && (
        <ChipSelect
          label="remote project"
          prefix="in"
          value={value.project}
          onChange={(project) =>
            onChange({
              ...value,
              project: project === 'new' || project === 'named' ? project : 'default',
            })
          }
          options={[
            { id: 'default', name: "this machine's project" },
            { id: 'new', name: 'a new project' },
            { id: 'named', name: 'a project I name…' },
          ]}
        />
      )}
      {value.on === 'antigravity' && value.project === 'named' && (
        <label className={CHIP}>
          <span className="sr-only">remote project name or id</span>
          <input
            value={value.name}
            onChange={(event) => onChange({ ...value, name: event.target.value })}
            placeholder="project name or id"
            className="w-36 bg-transparent font-mono text-xs text-fg-1 placeholder:text-fg-3 focus:outline-none"
          />
        </label>
      )}
    </>
  )
}

/** What a start that takes a while says while it runs. */
export function CloudStarting({ choice }: { choice: CloudChoice }) {
  if (choice.on === 'codex')
    return (
      <p className="mt-1 inline-flex items-center gap-1.5 px-0.5 text-xs text-fg-2">
        <Spinner />
        Starting in Codex Cloud; the thread opens once Codex names it…
      </p>
    )
  if (choice.on !== 'antigravity') return null
  return (
    <p className="mt-1 px-0.5 text-xs text-fg-2">
      Starting <code className="font-mono">agy --remote-agent</code> in a terminal Silt keeps for it, up to a minute and a half.
      Silt never types into it, so it never answers agy's prompts for you.
    </p>
  )
}

/** A launch Silt can't record: how to continue it, and why it isn't a thread. */
function RemoteConversation({ launch }: { launch: CloudLaunch }) {
  const command = launch.resume ?? ''
  return (
    <>
      {command && (
        <span className="flex min-w-0 basis-full flex-wrap items-center gap-2 text-xs">
          <span className="text-fg-2">Continue in your terminal</span>
          <code className="max-w-full min-w-0 truncate rounded-sm border border-line bg-bg px-2 py-0.5 font-mono text-2xs text-fg-1 select-all md:max-w-[420px]">
            {command}
          </code>
          <button
            type="button"
            className="inline-flex h-6 items-center gap-1 rounded-sm px-1.5 text-xs text-fg-2 hover:bg-surface-2 max-md:min-h-11"
            onClick={() => {
              void navigator.clipboard?.writeText(command).then(
                () => toast('Command copied', 'ok'),
                () => undefined,
              )
            }}
          >
            <Icon name="copy" className="h-3 w-3" />
            Copy
          </button>
        </span>
      )}
      {launch.warnings.map((warning) => (
        <span key={warning} className="flex basis-full items-start gap-1.5 text-xs text-warn-fg">
          <Icon name="alert" className="mt-px h-3.5 w-3.5 shrink-0" />
          {warning}
        </span>
      ))}
      <span className="basis-full text-xs text-fg-2">
        Not recorded: Antigravity keeps a remote conversation's transcript in its cloud, out of Silt's reach for now.
      </span>
    </>
  )
}

/** The cloud sessions started from this machine, each linked to its thread once one records it. */
export function CloudLaunches() {
  const now = useNow()
  const launches = useQuery({
    queryKey: keys.cloudLaunches,
    queryFn: api.cloudLaunches,
    enabled: !hosted(),
  })
  if (!launches.data?.length) return null
  return (
    <section aria-labelledby="cloud-sessions" className="flex flex-col gap-1.5">
      <h2 id="cloud-sessions" className="font-mono text-2xs tracking-[0.06em] text-fg-2 uppercase">
        Cloud sessions
      </h2>
      <ul className="flex flex-col gap-1.5">
        {[...launches.data].reverse().map((launch) => {
          const remote = launch.agent === 'antigravity'
          const state = remote ? null : launch.running ? 'working' : launch.thread ? 'recording' : 'waiting for its thread'
          return (
            <li
              key={launch.id}
              className="flex flex-wrap items-center gap-x-3 gap-y-1.5 rounded-md border border-line bg-elevated px-3 py-2 text-sm"
            >
              <Dot tone={launch.thread || (remote && launch.warnings.length === 0) ? 'ok' : 'warn'} />
              {launch.thread ? (
                <Link
                  to="/t/$id"
                  params={{ id: launch.thread }}
                  className="min-w-0 flex-1 truncate text-fg-1 hover:text-accent-fg"
                >
                  {launch.task}
                </Link>
              ) : (
                <span className="min-w-0 flex-1 truncate">{launch.task}</span>
              )}
              <span className="font-mono text-2xs text-fg-2 max-md:basis-full">
                {[
                  projectName(launch.repo),
                  AGENT_NAME[launch.agent],
                  launch.project ?? (remote ? "this machine's project" : null),
                  state,
                ]
                  .filter(Boolean)
                  .join(' · ')}{' '}
                · <span data-volatile>{ago(launch.started_ms, now)}</span>
              </span>
              {launch.url && (
                <a href={launch.url} target="_blank" rel="noreferrer" className="text-2xs text-accent-fg">
                  {new URL(launch.url).host}
                </a>
              )}
              {remote && <RemoteConversation launch={launch} />}
            </li>
          )
        })}
      </ul>
    </section>
  )
}

/** Whether a turn of the Codex Cloud thread streams now, as the daemon running its codex says. */
function useCodexCloudRunning(thread: ThreadSummary): boolean {
  const launches = useQuery({
    queryKey: keys.cloudLaunches,
    queryFn: api.cloudLaunches,
    enabled: codexCloudHere(thread),
    refetchInterval: (query) => (query.state.data?.some((launch) => launch.running) ? 2000 : 15_000),
  })
  return Boolean(launches.data?.some((launch) => launch.thread === thread.id && launch.running))
}

/** A Codex Cloud thread: where it runs, that its work comes back as a branch, and how to go on when it waits. */
function CodexCloudThread({ thread }: { thread: ThreadSummary }) {
  const id = thread.cloud ?? ''
  return (
    <section aria-label="cloud session" className="flex flex-col gap-2 rounded-md border border-line bg-elevated px-3 py-2.5">
      <p className="flex flex-wrap items-center gap-1.5 text-xs text-fg-2">
        <Icon name="cloud" className="h-3.5 w-3.5 shrink-0" />
        Runs in Codex Cloud, through your own codex.
        <span className="font-mono text-2xs text-fg-3" title={id}>
          {id.slice(0, 8)}
        </span>
      </p>
      <p className="text-xs text-fg-2">
        Its changes come back as the branch it pushes, not as this thread's files: fetch that branch to work on them here. If it
        waits for approval or input, continue it in an interactive client:{' '}
        <code className="font-mono text-2xs">codex resume --cloud {id}</code>
      </p>
      {!codexCloudHere(thread) && (
        <p className="text-xs text-fg-2">
          Follow-ups go from{' '}
          {thread.machine ? <span className="text-fg-1">{thread.machine}</span> : 'the machine that started it'}, which runs its
          codex and records it.
        </p>
      )}
    </section>
  )
}

/** The composer of a Codex Cloud thread on the machine recording it: a follow-up runs `codex exec --cloud resume`. */
export function CodexCloudComposer({ thread, onSent }: { thread: ThreadSummary; onSent?: () => void }) {
  const [text, setText] = useState('')
  const [sending, setSending] = useState(false)
  const running = useCodexCloudRunning(thread)
  const busy = running || sending
  const send = () => {
    if (!text.trim() || busy) return
    setSending(true)
    api
      .cloudSend(thread.id, text.trim())
      .then(
        () => {
          setText('')
          onSent?.()
        },
        (failure: unknown) => toast(message(failure), 'danger'),
      )
      .finally(() => setSending(false))
  }
  return (
    <section aria-label="follow-up to Codex Cloud" className="flex flex-col gap-2">
      <ComposerBox
        id={`cloud-${thread.id}`}
        label="follow-up to Codex Cloud"
        rows={1}
        layout="inline"
        value={text}
        onChange={setText}
        onSend={send}
        placeholder={
          running ? 'Codex Cloud is working on this turn; send a follow-up once it ends' : 'Send Codex Cloud a follow-up'
        }
        enter="send to Codex Cloud"
        send={{ label: 'Send', title: 'Send to Codex Cloud', disabled: !text.trim() || busy, busy: sending }}
        note={
          running && (
            <span className="inline-flex items-center gap-1.5 text-xs text-fg-2">
              <Spinner />
              Working in Codex Cloud
            </span>
          )
        }
        tools={
          <span
            className="inline-flex h-7 items-center gap-1.5 px-2 text-xs text-fg-2"
            title="A follow-up keeps the thread's model and environment"
          >
            <Icon name="cloud" className="h-3.5 w-3.5" />
            Codex Cloud
          </span>
        }
      />
    </section>
  )
}

/** A cloud thread's link to claude.ai, and on the machine serving the app, a reply box that queues a message into the session. */
export function CloudSession({ thread }: { thread: ThreadSummary }) {
  const [text, setText] = useState('')
  const [sending, setSending] = useState(false)
  if (!thread.cloud) return null
  if (thread.cloud_agent === 'codex') return <CodexCloudThread thread={thread} />
  const url = `https://claude.ai/code/${thread.cloud}`
  // Resumed here, the thread follows the session on this machine, not the cloud one.
  const steerable = !hosted() && thread.location !== 'here'
  const send = () => {
    setSending(true)
    api
      .cloudSend(thread.id, text.trim())
      .then(
        () => {
          toast('Sent to the cloud session; its reply arrives as the next turn', 'ok')
          setText('')
        },
        (failure: unknown) => toast(message(failure), 'danger'),
      )
      .finally(() => setSending(false))
  }
  return (
    <section aria-label="cloud session" className="flex flex-col gap-2 rounded-md border border-line bg-elevated px-3 py-2.5">
      <p className="flex items-center gap-1.5 text-xs text-fg-2">
        <Icon name="cloud" className="h-3.5 w-3.5" />
        Runs as a Claude Code cloud session.
        <a href={url} target="_blank" rel="noreferrer" className="text-accent-fg">
          Open on claude.ai
        </a>
      </p>
      {steerable && (
        <form
          className="flex items-end gap-2"
          onSubmit={(event) => {
            event.preventDefault()
            if (text.trim() && !sending) send()
          }}
        >
          <textarea
            aria-label="message to the cloud session"
            rows={2}
            value={text}
            onChange={(event) => setText(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Enter' && (event.metaKey || event.ctrlKey) && text.trim() && !sending) {
                event.preventDefault()
                send()
              }
            }}
            placeholder="Send the cloud session a follow-up"
            className="min-w-0 flex-1 resize-none rounded-sm border border-line bg-surface px-2.5 py-1.5 text-sm placeholder:text-fg-2 focus:outline-none"
          />
          <Button type="submit" variant="primary" disabled={!text.trim() || sending}>
            {sending ? 'Sending…' : 'Send'}
          </Button>
        </form>
      )}
    </section>
  )
}
