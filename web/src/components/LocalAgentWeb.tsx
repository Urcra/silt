import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { api, type KeptKey, type LocalWebSettings, type WebSearch } from '../api'
import { keys, message } from '../query'
import { Button, Input, toast } from '../ui'

const ROW = 'grid grid-cols-1 gap-2 border-b border-line-subtle px-4 py-3 last:border-b-0 md:grid-cols-[200px_minmax(0,1fr)]'

const PROVIDERS: { id: WebSearch; label: string }[] = [
  { id: 'duckduckgo', label: 'DuckDuckGo (no key)' },
  { id: 'searxng', label: 'SearXNG' },
  { id: 'brave', label: 'Brave Search' },
  { id: 'tavily', label: 'Tavily' },
  { id: 'off', label: 'Off' },
]

/** A search API's key: kept in the keyring, to replace or forget, or typed to keep. */
function SearchKey({ provider, kept, onKept }: { provider: WebSearch; kept: KeptKey | undefined; onKept: () => void }) {
  const [value, setValue] = useState('')
  const [replacing, setReplacing] = useState(false)
  const [failed, setFailed] = useState<string>()
  const name = PROVIDERS.find((choice) => choice.id === provider)?.label ?? provider
  const keep = (key: string | null) => {
    setFailed(undefined)
    api.setLocalWebKey(provider, key).then(
      () => {
        setValue('')
        setReplacing(false)
        onKept()
      },
      (failure: unknown) => setFailed(message(failure)),
    )
  }
  if (kept && !replacing) {
    return (
      <span className="flex flex-wrap items-center gap-1.5">
        <span className="inline-flex items-center gap-1 rounded-sm border border-line px-1.5 py-0.5 text-xs">
          <span className="font-mono">…{kept.tail}</span>
          <span className="text-fg-3">in the keyring</span>
        </span>
        <Button variant="ghost" size="sm" onClick={() => setReplacing(true)}>
          Replace
        </Button>
        <Button variant="ghost" size="sm" onClick={() => keep(null)}>
          Forget
        </Button>
      </span>
    )
  }
  return (
    <span className="flex flex-col gap-1">
      <form
        className="flex flex-wrap items-center gap-1.5"
        onSubmit={(event) => {
          event.preventDefault()
          if (value.trim()) keep(value.trim())
        }}
      >
        <Input
          aria-label={`${name} API key`}
          type="password"
          autoComplete="off"
          value={value}
          onChange={(event) => setValue(event.target.value)}
          className="w-full font-mono text-xs md:w-64"
        />
        <Button type="submit" disabled={!value.trim()}>
          Keep in the keyring
        </Button>
        {replacing && (
          <Button variant="ghost" onClick={() => setReplacing(false)}>
            Cancel
          </Button>
        )}
      </form>
      {failed && (
        <span role="alert" className="text-xs text-danger">
          {failed}
        </span>
      )}
    </span>
  )
}

/** What Silt's own agent searches the web with on this machine, and the tools it has (ADR 0229). */
export function LocalAgentWeb() {
  const queries = useQueryClient()
  const view = useQuery({ queryKey: keys.localWeb, queryFn: api.localWebSettings })
  const [address, setAddress] = useState<string>()
  // A provider chosen but not saved yet: SearXNG waits for its address.
  const [choice, setChoice] = useState<WebSearch>()
  const refresh = () => void queries.invalidateQueries({ queryKey: keys.localWeb })
  const save = (settings: LocalWebSettings) =>
    api.setLocalWebSettings(settings).then(
      () => {
        setChoice(undefined)
        setAddress(undefined)
        refresh()
      },
      (failure: unknown) => toast(message(failure), 'danger'),
    )
  const settings = view.data?.settings
  const search = choice ?? settings?.search ?? 'duckduckgo'
  const url = address ?? settings?.searxng_url ?? ''
  return (
    <>
      <h3 className="text-sm font-medium">Silt's own agent</h3>
      <div className="overflow-hidden rounded-md border border-line bg-elevated text-sm">
        <div className={ROW}>
          <div className="flex flex-col">
            <span>Web search</span>
            <span className="text-2xs text-fg-3">For what it doesn't know or can't find in the project</span>
          </div>
          <div className="flex flex-col gap-1.5">
            {view.error && <span className="text-xs text-danger">{message(view.error)}</span>}
            <span className="flex flex-wrap items-center gap-2">
              <select
                aria-label="web search for Silt's own agent"
                value={search}
                disabled={!view.data}
                onChange={(event) => {
                  const chosen = event.target.value as WebSearch
                  setChoice(chosen)
                  if (chosen !== 'searxng' || url) void save({ search: chosen, searxng_url: url || undefined })
                }}
                className="h-7 rounded-sm border border-line bg-surface-1 px-2 text-xs text-fg-1 disabled:opacity-50 max-md:min-h-11"
              >
                {PROVIDERS.map((choice) => (
                  <option key={choice.id} value={choice.id}>
                    {choice.label}
                  </option>
                ))}
              </select>
              {search === 'searxng' && (
                <form
                  className="flex flex-wrap items-center gap-1.5"
                  onSubmit={(event) => {
                    event.preventDefault()
                    void save({ search, searxng_url: url.trim() || undefined })
                  }}
                >
                  <Input
                    aria-label="SearXNG address"
                    placeholder="http://localhost:8888"
                    value={url}
                    onChange={(event) => setAddress(event.target.value)}
                    className="w-full font-mono text-xs md:w-64"
                  />
                  <Button type="submit" disabled={!url.trim() || url === settings?.searxng_url}>
                    Save
                  </Button>
                </form>
              )}
            </span>
            {(search === 'brave' || search === 'tavily') && (
              <SearchKey provider={search} kept={view.data?.keys[search]} onKept={refresh} />
            )}
            <span className="text-2xs text-fg-2">
              {search === 'duckduckgo' &&
                'Needs no key. When DuckDuckGo refuses a search, the agent says so; choose SearXNG or an API then. '}
              {search === 'searxng' && 'An instance you run, with its JSON output turned on. '}
              {(search === 'brave' || search === 'tavily') &&
                'The key stays in this computer’s keyring; the model never sees it. '}
              Off in Local only workspaces, since a search leaves the machine.
            </span>
          </div>
        </div>
        <div className={ROW}>
          <span>Its tools</span>
          <p className="text-xs text-fg-2">
            It reads, searches, edits and writes files and runs commands in the project, fetches web pages, and has Silt’s tools:
            history, other agents, memory, skills, artifacts and plugins. It asks before each as its mode says.
          </p>
        </div>
      </div>
    </>
  )
}
