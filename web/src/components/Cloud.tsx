// Cloud sessions, started and steered through the person's own agent CLI on
// the machine serving the app: Claude Code's (ADR 0040) and Codex Cloud
// threads (ADR 0218).

import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { api, type CloudLaunch, type ThreadSummary } from '../api'
import { codexCloudHere } from '../cloud'
import { useNow } from '../now'
import { projectName } from '../projects'
import { keys, message } from '../query'
import { hosted } from '../served'
import { ago } from '../time'
import { Button, Dot, Icon, Spinner, toast } from '../ui'
import { ComposerBox } from './Composer'

/** The cloud sessions started from this machine, each linked to its thread once one records it. */
export function CloudLaunches() {
  const now = useNow()
  const launches = useQuery({ queryKey: keys.cloudLaunches, queryFn: api.cloudLaunches, enabled: !hosted() })
  if (!launches.data?.length) return null
  return (
    <section aria-labelledby="cloud-sessions" className="flex flex-col gap-1.5">
      <h2 id="cloud-sessions" className="font-mono text-2xs tracking-[0.06em] text-fg-2 uppercase">
        Cloud sessions
      </h2>
      <ul className="flex flex-col gap-1.5">
        {[...launches.data].reverse().map((launch) => (
          <li
            key={launch.id}
            className="flex flex-wrap items-center gap-x-3 gap-y-0.5 rounded-md border border-line bg-elevated px-3 py-2 text-sm"
          >
            <Dot tone={launch.thread ? 'ok' : 'warn'} />
            {launch.thread ? (
              <Link to="/t/$id" params={{ id: launch.thread }} className="min-w-0 flex-1 truncate text-fg-1 hover:text-accent-fg">
                {launch.task}
              </Link>
            ) : (
              <span className="min-w-0 flex-1 truncate">{launch.task}</span>
            )}
            <span className="font-mono text-2xs text-fg-2">
              {projectName(launch.repo)} · {launch.agent === 'codex' ? 'Codex' : 'Claude Code'} · {launchState(launch)} ·{' '}
              <span data-volatile>{ago(launch.started_ms, now)}</span>
            </span>
            {launch.url && (
              <a href={launch.url} target="_blank" rel="noreferrer" className="text-2xs text-accent-fg">
                claude.ai
              </a>
            )}
          </li>
        ))}
      </ul>
    </section>
  )
}

function launchState(launch: CloudLaunch): string {
  if (launch.running) return 'working'
  return launch.thread ? 'recording' : 'waiting for its thread'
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
