import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import {
  api,
  type FoundModel,
  type LocalModel,
  type ModelBackend,
  type ModelFit,
  type ModelPlacement,
  type ModelSampling,
  type ModelSettings,
} from '../api'
import { keys, message } from '../query'
import { SETTINGS_HEADING } from '../settingsContext'
import { Button, Dot, EmptyState, Icon, Input, Switch, cx, toast } from '../ui'
import { LocalAgentWeb } from './LocalAgentWeb'

const FIT: Record<ModelFit, { label: string; tone: string }> = {
  fits: { label: 'Fits', tone: 'text-ok' },
  tight: { label: 'Tight', tone: 'text-warn-fg' },
  too_big: { label: 'Too big here', tone: 'text-danger' },
}

/** What a download of llama.cpp itself is called, as `silt_daemon::models::RUNTIME` names it. */
const RUNTIME = 'llama.cpp'

function gigabytes(bytes: number): string {
  return bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${Math.round(bytes / 1e6)} MB`
}

function Fit({ fit }: { fit: ModelFit }) {
  return <span className={cx('text-2xs font-medium', FIT[fit].tone)}>{FIT[fit].label}</span>
}

const BACKEND: Record<ModelBackend, string> = {
  cuda: 'CUDA',
  vulkan: 'Vulkan',
  metal: 'Metal',
  rocm: 'ROCm',
  sycl: 'SYCL',
  cpu: 'CPU',
  other: '',
}

const PLACEMENT: Record<ModelPlacement, string> = {
  gpu: 'On the GPU',
  gpu_and_cpu: 'Partly on the CPU',
  cpu: 'On the CPU',
}

const ROW = 'grid grid-cols-1 gap-2 border-b border-line-subtle px-4 py-3 last:border-b-0 md:grid-cols-[200px_minmax(0,1fr)]'
const FIELD = 'h-7 rounded-sm border border-line bg-surface-1 px-2 text-xs text-fg-1 disabled:opacity-50 max-md:min-h-11'

function Label({ title, hint }: { title: string; hint: string }) {
  return (
    <div className="flex flex-col">
      <span>{title}</span>
      <span className="text-2xs text-fg-3">{hint}</span>
    </div>
  )
}

/** A number typed in a field, or nothing when it's empty; `NaN` when it isn't a number. */
function parsed(text: string): number | null {
  const trimmed = text.trim().replace(/[\s.,_](?=\d{3}\b)/g, '')
  return trimmed === '' ? null : Number(trimmed)
}

const SAMPLING: { key: keyof ModelSampling; label: string }[] = [
  { key: 'temperature', label: 'Temperature' },
  { key: 'top_p', label: 'Top-p' },
  { key: 'top_k', label: 'Top-k' },
  { key: 'min_p', label: 'Min-p' },
  { key: 'presence_penalty', label: 'Presence penalty' },
]

/** How a model runs: its context, KV cache, sampling and drafting ahead (#574). Saving restarts it if it's loaded. */
function ModelSettingsForm({ model, onDone }: { model: LocalModel; onDone: () => void }) {
  const [context, setContext] = useState(model.chosen_context?.toLocaleString() ?? '')
  const [kvCache, setKvCache] = useState(model.kv_cache)
  const [sampling, setSampling] = useState<Record<keyof ModelSampling, string>>(
    () =>
      Object.fromEntries(SAMPLING.map(({ key }) => [key, model.sampling[key]?.toString() ?? ''])) as Record<
        keyof ModelSampling,
        string
      >,
  )
  const [drafting, setDrafting] = useState(model.draft !== null)
  const [draft, setDraft] = useState((model.draft ?? 2).toString())
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string>()
  const chosen = parsed(context)
  const contextBad = chosen !== null && (!Number.isInteger(chosen) || chosen < 512)
  const samplingBad = SAMPLING.some(({ key }) => Number.isNaN(parsed(sampling[key]) ?? 0))
  const draftBad = drafting && !(Number.isInteger(Number(draft)) && Number(draft) >= 1 && Number(draft) <= 16)
  const gpu = model.gpu_context
  const save = () => {
    setSaving(true)
    setError(undefined)
    const settings: ModelSettings = {
      model: model.id,
      context: chosen,
      kv_cache: kvCache,
      sampling: Object.fromEntries(SAMPLING.map(({ key }) => [key, parsed(sampling[key])])) as ModelSampling,
      draft: model.mtp && drafting ? Number(draft) : null,
    }
    api.setModel(settings).then(
      (said) => {
        setSaving(false)
        toast(said, 'ok')
        onDone()
      },
      (failure: unknown) => {
        setSaving(false)
        setError(message(failure))
      },
    )
  }
  return (
    <form
      aria-label={`settings of ${model.id}`}
      className="border-t border-line-subtle"
      onSubmit={(event) => {
        event.preventDefault()
        if (!contextBad && !samplingBad && !draftBad) save()
      }}
    >
      {error && (
        <div
          role="alert"
          className="mx-4 mt-3 flex items-start gap-2 rounded-md border border-danger bg-danger-tint px-2.5 py-2 text-xs text-fg-1"
        >
          {error}
        </div>
      )}
      <div className={ROW}>
        <Label title="Context" hint="The tokens it can hold: prompt, files, tool results and answer together" />
        <div className="flex flex-col gap-1.5">
          <span className="flex flex-wrap items-center gap-2">
            <Input
              aria-label="context in tokens"
              aria-invalid={contextBad || undefined}
              placeholder="auto"
              value={context}
              onChange={(event) => setContext(event.target.value)}
              className={cx('w-32 font-mono text-xs', contextBad && 'border-danger')}
            />
            <span className="text-xs text-fg-2">tokens</span>
            <Button variant="ghost" size="sm" disabled={context === ''} onClick={() => setContext('')}>
              Use auto
            </Button>
          </span>
          <span className="text-2xs text-fg-2">
            {gpu.state === 'up_to' &&
              `Fits wholly on the GPU up to ${gpu.context.toLocaleString()} tokens here, with this KV cache. `}
            {gpu.state === 'measuring' &&
              'How much fits wholly on the GPU shows once it’s measured, while the model isn’t loaded. '}
            {gpu.state === 'too_big' && 'Part of it runs on the CPU at any context here. '}
            It runs with {model.context.toLocaleString()} now. Auto takes what fits when the model starts, at least 8,192.
          </span>
        </div>
      </div>
      <div className={ROW}>
        <Label title="KV cache" hint="How the context is kept in memory" />
        <span>
          <select aria-label="KV cache" value={kvCache} onChange={(event) => setKvCache(event.target.value)} className={FIELD}>
            <option value="q8_0">q8_0: half of f16's memory, for little loss</option>
            <option value="f16">f16: for a model that does worse with q8_0</option>
          </select>
        </span>
      </div>
      <div className={ROW}>
        <Label title="Sampling" hint="How it picks each next token" />
        <div className="flex flex-col gap-1.5">
          <div className="grid max-w-xl grid-cols-2 gap-2 md:grid-cols-5">
            {SAMPLING.map(({ key, label }) => (
              <label key={key} className="flex flex-col gap-1 text-2xs text-fg-2">
                {label}
                <Input
                  aria-label={label}
                  placeholder="default"
                  value={sampling[key]}
                  onChange={(event) => setSampling({ ...sampling, [key]: event.target.value })}
                  className="w-full font-mono text-xs"
                />
              </label>
            ))}
          </div>
          <span className="text-2xs text-fg-2">
            Empty takes llama.cpp's default. Loops, rambling or broken tool calls usually mean the sampling doesn't suit the
            model; its makers' are read from its card when it's downloaded.
          </span>
        </div>
      </div>
      {model.mtp && (
        <div className={ROW}>
          <Label title="Draft ahead" hint="Speculative decoding, with the model's own MTP layer" />
          <div className="flex flex-col gap-1.5">
            <span className="flex flex-wrap items-center gap-2 text-xs">
              <Switch on={drafting} label="Draft ahead with the MTP layer" onChange={setDrafting} />
              Draft
              <Input
                aria-label="tokens to draft"
                disabled={!drafting}
                value={draft}
                onChange={(event) => setDraft(event.target.value)}
                className={cx('w-12 font-mono text-xs', draftBad && 'border-danger')}
              />
              tokens ahead
            </span>
            <span className="text-2xs text-fg-2">The same answers, sooner. Only models with an MTP layer offer it.</span>
          </div>
        </div>
      )}
      <div className="flex flex-wrap items-center gap-2 px-4 py-3">
        <Button variant="primary" type="submit" disabled={saving || contextBad || samplingBad || draftBad}>
          {saving ? 'Saving…' : 'Save'}
        </Button>
        <Button onClick={onDone}>Cancel</Button>
        <span className="text-xs text-fg-2">Saving restarts the model if it's loaded.</span>
      </div>
    </form>
  )
}

/** Where a model came from: its repository, or a file's name, whose whole path is in the title. */
function shownSource(source: string): string {
  return /^(\/|[A-Za-z]:[\\/])/.test(source) ? (source.split(/[\\/]/).pop() ?? source) : source
}

function Installed({ model, onRemove, onChanged }: { model: LocalModel; onRemove: () => void; onChanged: () => void }) {
  const [open, setOpen] = useState(false)
  return (
    <li className="border-b border-line-subtle text-sm last:border-b-0">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 px-4 py-3">
        <span className="min-w-0 flex-1 basis-64">
          <span className="font-medium">{model.name}</span>
          <span className="ml-2 font-mono text-2xs text-fg-2">{model.id}</span>
          <span className="block text-xs text-fg-2">
            From{' '}
            <span title={model.source} className="break-all">
              {shownSource(model.source)}
            </span>{' '}
            · {gigabytes(model.size)} · {model.context.toLocaleString()} tokens of context
            {model.draft !== null && ` · drafts ${model.draft} ahead`}
          </span>
        </span>
        <span className="flex flex-wrap items-center gap-x-3 gap-y-1">
          {model.placement ? (
            <span
              className={cx(
                'inline-flex items-center gap-1.5 text-2xs font-medium',
                model.placement === 'gpu' ? 'text-ok' : 'text-warn-fg',
              )}
            >
              <Dot tone={model.placement === 'gpu' ? 'ok' : 'warn'} />
              {PLACEMENT[model.placement]}
            </span>
          ) : (
            <Fit fit={model.fit} />
          )}
          <Button variant="ghost" size="sm" aria-expanded={open} onClick={() => setOpen(!open)}>
            <Icon name="chevronRight" className={cx('h-3 w-3 transition-transform', open && 'rotate-90')} />
            Settings
          </Button>
          <Button variant="ghost" size="sm" onClick={onRemove}>
            Remove
          </Button>
        </span>
      </div>
      {open && (
        <ModelSettingsForm
          model={model}
          onDone={() => {
            setOpen(false)
            onChanged()
          }}
        />
      )}
    </li>
  )
}

/** A repository a search found, opening to its quantizations. */
function Found({ found, busy, onPull }: { found: FoundModel; busy: boolean; onPull: (source: string) => void }) {
  const [open, setOpen] = useState(false)
  const files = useQuery({
    queryKey: keys.modelFiles(found.repo),
    queryFn: () => api.modelFiles(found.repo),
    enabled: open,
  })
  return (
    <li className="border-b border-line-subtle text-sm last:border-b-0">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        className="flex w-full items-center gap-3 px-4 py-2.5 text-left hover:bg-surface-2 max-md:min-h-11"
      >
        <span className="min-w-0 flex-1 truncate font-mono text-xs">{found.repo}</span>
        {found.vision && <span className="rounded-sm bg-info-tint px-1.5 font-mono text-2xs text-fg-1">sees images</span>}
        <span className="text-2xs text-fg-2">{found.downloads.toLocaleString()} downloads</span>
      </button>
      {open && (
        <div className="px-4 pb-3">
          {files.isPending && <p className="text-xs text-fg-2">Asking Hugging Face…</p>}
          {files.error && <p className="text-xs text-danger">{message(files.error)}</p>}
          {files.data && (
            <>
              <p className="pb-1 text-xs text-fg-2">
                {[
                  files.data.architecture,
                  files.data.context_length && `trained for ${files.data.context_length.toLocaleString()} tokens of context`,
                ]
                  .filter(Boolean)
                  .join(' · ')}
              </p>
              {files.data.quantizations.length === 0 && (
                <p className="text-xs text-fg-2">
                  No GGUF file here that Silt can check: each needs the SHA-256 Hugging Face keeps for it.
                </p>
              )}
              <ul aria-label={`quantizations of ${found.repo}`} className="flex flex-col">
                {files.data.quantizations.map((quantization) => (
                  <li key={quantization.source} className="flex flex-wrap items-center gap-x-3 gap-y-1 py-1.5">
                    <span className="min-w-28 font-mono text-xs">{quantization.label}</span>
                    <span className="flex-1 text-xs text-fg-2">
                      {gigabytes(quantization.size)}
                      {quantization.parts > 1 && ` in ${quantization.parts} parts`} · {quantization.context.toLocaleString()}{' '}
                      tokens of context here
                    </span>
                    <Fit fit={quantization.fit} />
                    <Button size="sm" disabled={busy} onClick={() => onPull(quantization.source)}>
                      Download
                    </Button>
                  </li>
                ))}
              </ul>
            </>
          )}
        </div>
      )}
    </li>
  )
}

/** The models this machine runs itself, and finding others on Hugging Face (ADR 0092). */
export function LocalModelsSettings() {
  const queries = useQueryClient()
  const view = useQuery({
    queryKey: keys.models,
    queryFn: api.models,
    refetchInterval: (query) => (query.state.data?.pull ? 1000 : false),
  })
  const [words, setWords] = useState('')
  const [asked, setAsked] = useState('')
  const found = useQuery({
    queryKey: keys.modelSearch(asked),
    queryFn: () => api.searchModels(asked),
  })
  const [source, setSource] = useState('')
  const [error, setError] = useState<string>()
  const refresh = () => void queries.invalidateQueries({ queryKey: keys.models })
  const pull = (wanted: string) => {
    setError(undefined)
    api.pullModel(wanted).then(refresh, (failure: unknown) => setError(message(failure)))
  }
  const fetchRuntime = () => {
    setError(undefined)
    api.pullRuntime().then(refresh, (failure: unknown) => setError(message(failure)))
  }
  const remove = (id: string) => {
    setError(undefined)
    api.removeModel(id).then(
      (said) => {
        toast(said, 'ok')
        refresh()
      },
      (failure: unknown) => setError(message(failure)),
    )
  }
  const current = view.data
  const pulling = current?.pull
  return (
    <section aria-label="Local models" className="flex flex-col gap-3">
      <h2 className={SETTINGS_HEADING}>Local models</h2>
      <p className="text-sm text-fg-2">
        Models Silt runs on this machine with llama.cpp, for Silt's own agent and for Claude Code. What you send them stays here.
        A model is downloaded only when you ask for it.
      </p>
      {current && (
        <p className="text-xs text-fg-2">
          {current.server && current.runtime?.version ? (
            <span title={current.server}>
              llama.cpp <code className="font-mono">{current.runtime.version.replace(/-dev$/, '')}</code>
              {current.runtime.build !== null && (
                <>
                  {' '}
                  (build <code className="font-mono">b{current.runtime.build}</code>
                  {BACKEND[current.runtime.backend] && `, ${BACKEND[current.runtime.backend]}`})
                </>
              )}
              {current.runtime.fetched ? ', which Silt fetched' : ', your own'}
            </span>
          ) : current.server ? (
            <>
              llama-server: <code className="font-mono">{current.server}</code>
            </>
          ) : (
            <span className="inline-flex flex-wrap items-center gap-2">
              No llama-server found.
              <Button size="sm" disabled={Boolean(pulling)} onClick={fetchRuntime}>
                Download llama.cpp
              </Button>
              or put one on the PATH, such as a CUDA build for an NVIDIA GPU.
            </span>
          )}
          {' · '}
          {current.devices.length > 0
            ? current.devices.map((device) => `${device.description} (${gigabytes(device.total)})`).join(', ')
            : 'no GPU found'}
          {' · '}room for models: {gigabytes(current.room)}
        </p>
      )}
      {current && current.models.length === 0 && (
        <EmptyState title="No models here yet">Find one below, or add a GGUF file you have.</EmptyState>
      )}
      {current && current.models.length > 0 && (
        <ul aria-label="models here" className="overflow-hidden rounded-md border border-line bg-elevated">
          {current.models.map((model) => (
            <Installed key={model.id} model={model} onRemove={() => remove(model.id)} onChanged={refresh} />
          ))}
        </ul>
      )}
      {pulling && (
        <p role="status" className="text-xs text-fg-2">
          Downloading {pulling.id === RUNTIME ? 'llama.cpp' : pulling.id}…{' '}
          {pulling.total > 0 ? `${gigabytes(pulling.done)} of ${gigabytes(pulling.total)}` : ''}
        </p>
      )}
      {current?.failed && (
        <p className="text-xs text-danger">
          {current.failed.id} didn't download: {current.failed.reason}
        </p>
      )}
      <LocalAgentWeb />
      <h3 className="text-sm font-medium">Find a model</h3>
      <form
        className="flex gap-1.5"
        onSubmit={(event) => {
          event.preventDefault()
          setAsked(words.trim())
        }}
      >
        <Input
          aria-label="search Hugging Face"
          placeholder="qwen coder, gpt-oss, abliterated…"
          value={words}
          onChange={(event) => setWords(event.target.value)}
          className="min-w-0 flex-1 text-xs"
        />
        <Button type="submit">Search</Button>
      </form>
      <p className="text-xs text-fg-2">
        {asked ? `GGUF models on Hugging Face matching “${asked}”` : 'The most downloaded GGUF models on Hugging Face'}, the most
        downloaded first. Open one to see its quantizations and which fit here.
      </p>
      {found.isPending && <p className="text-xs text-fg-2">Asking Hugging Face…</p>}
      {found.error && <p className="text-xs text-danger">{message(found.error)}</p>}
      {found.data && found.data.length === 0 && <p className="text-xs text-fg-2">Nothing found.</p>}
      {found.data && found.data.length > 0 && (
        <ul aria-label="found on Hugging Face" className="overflow-hidden rounded-md border border-line bg-elevated">
          {found.data.map((model) => (
            <Found key={model.repo} found={model} busy={Boolean(pulling)} onPull={pull} />
          ))}
        </ul>
      )}
      <form
        className="flex flex-col gap-1.5 text-sm"
        onSubmit={(event) => {
          event.preventDefault()
          if (source.trim()) pull(source.trim())
        }}
      >
        <span className="font-medium">Another model</span>
        <span className="text-xs text-fg-2">
          A GGUF on Hugging Face as <code className="font-mono">owner/repo:file.gguf</code>, or the full path of a GGUF file on
          this machine, which stays where it is.
        </span>
        <span className="flex gap-1.5">
          <Input
            aria-label="model to add"
            placeholder="unsloth/Qwen3.6-27B-GGUF:Qwen3.6-27B-Q4_K_M.gguf"
            value={source}
            onChange={(event) => setSource(event.target.value)}
            className="min-w-0 flex-1 font-mono text-xs"
          />
          <Button type="submit" disabled={Boolean(pulling)}>
            Add
          </Button>
        </span>
      </form>
      {error && <p className="text-xs text-danger">{error}</p>}
    </section>
  )
}
