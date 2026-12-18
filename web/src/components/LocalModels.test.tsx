import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import { afterEach, expect, test, vi } from 'vitest'
import type { LocalModel, LocalModels, LocalWebSettingsView } from '../api'
import { LocalModelsSettings } from './LocalModels'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

const QWEN: LocalModel = {
  id: 'qwen4-35b-a3b-ud-q4_k_xl',
  name: 'Qwen4-35B-A3B',
  source: 'unsloth/Qwen4-35B-A3B-GGUF',
  size: 36_239_364_384,
  context: 131_072,
  chosen_context: 131_072,
  kv_cache: 'q8_0',
  sampling: { temperature: 1, top_p: 0.95, top_k: 20, min_p: 0, presence_penalty: null },
  mtp: true,
  draft: 2,
  fit: 'fits',
  placement: 'gpu',
  gpu_context: { state: 'up_to', context: 262_144 },
  path: '/models/qwen4',
}

const VIEW: LocalModels = {
  server: '/runtimes/llama.cpp/b13368/llama-server',
  runtime: { version: '1.2.0', build: 13368, commit: '7b923e60a', release: 'v1.2.0', backend: 'cuda', fetched: true },
  devices: [{ description: 'NVIDIA GeForce RTX 5090', total: 34_200_000_000, free: 32_400_000_000 }],
  room: 32_400_000_000,
  models: [QWEN],
  pull: null,
  failed: null,
} as LocalModels

const WEB: LocalWebSettingsView = { settings: { search: 'duckduckgo' }, keys: {} }

/** Serves the page's reads, and records what it sends. */
function serve(web: LocalWebSettingsView = WEB) {
  const sent: { url: string; body: unknown }[] = []
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string, init?: RequestInit) => {
      const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status })
      if (init?.method === 'POST' || init?.method === 'PUT') {
        sent.push({ url, body: JSON.parse(String(init.body)) })
        return json('saved')
      }
      if (url.endsWith('/api/models')) return json(VIEW)
      if (url.includes('/api/models/search')) return json([])
      if (url.endsWith('/api/local-web')) return json(web)
      return json({}, 404)
    }),
  )
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <LocalModelsSettings />
    </QueryClientProvider>,
  )
  return sent
}

test("a model's settings save its context, sampling and drafting", async () => {
  const sent = serve()
  fireEvent.click(await screen.findByRole('button', { name: 'Settings' }))
  const form = within(screen.getByRole('form', { name: `settings of ${QWEN.id}` }))
  expect(form.getByText(/Fits wholly on the GPU up to 262,144 tokens/)).toBeInTheDocument()
  fireEvent.change(form.getByLabelText('context in tokens'), { target: { value: '262,144' } })
  fireEvent.change(form.getByLabelText('Presence penalty'), { target: { value: '1.5' } })
  fireEvent.change(form.getByLabelText('tokens to draft'), { target: { value: '3' } })
  fireEvent.click(form.getByRole('button', { name: 'Save' }))
  await vi.waitFor(() =>
    expect(sent).toEqual([
      {
        url: expect.stringContaining('/api/models/set'),
        body: {
          model: QWEN.id,
          context: 262_144,
          kv_cache: 'q8_0',
          sampling: { temperature: 1, top_p: 0.95, top_k: 20, min_p: 0, presence_penalty: 1.5 },
          draft: 3,
        },
      },
    ]),
  )
})

test('auto context and drafting off are sent as nothing', async () => {
  const sent = serve()
  fireEvent.click(await screen.findByRole('button', { name: 'Settings' }))
  const form = within(screen.getByRole('form', { name: `settings of ${QWEN.id}` }))
  fireEvent.click(form.getByRole('button', { name: 'Use auto' }))
  fireEvent.click(form.getByRole('switch', { name: 'Draft ahead with the MTP layer' }))
  fireEvent.click(form.getByRole('button', { name: 'Save' }))
  await vi.waitFor(() => expect(sent).toHaveLength(1))
  expect(sent[0].body).toMatchObject({ context: null, draft: null })
})

test('a context that is no number is refused before saving', async () => {
  const sent = serve()
  fireEvent.click(await screen.findByRole('button', { name: 'Settings' }))
  const form = within(screen.getByRole('form', { name: `settings of ${QWEN.id}` }))
  fireEvent.change(form.getByLabelText('context in tokens'), { target: { value: 'lots' } })
  expect(form.getByRole('button', { name: 'Save' })).toBeDisabled()
  expect(sent).toEqual([])
})

test("Silt's own agent searches with DuckDuckGo until another provider is chosen; SearXNG waits for its address", async () => {
  const sent = serve()
  const search = await screen.findByRole('combobox', { name: "web search for Silt's own agent" })
  await vi.waitFor(() => expect(search).toHaveValue('duckduckgo'))
  fireEvent.change(search, { target: { value: 'searxng' } })
  expect(sent).toEqual([])
  fireEvent.change(screen.getByLabelText('SearXNG address'), { target: { value: 'http://localhost:8888' } })
  fireEvent.click(screen.getByRole('button', { name: 'Save' }))
  await vi.waitFor(() =>
    expect(sent).toEqual([
      { url: expect.stringContaining('/api/local-web'), body: { search: 'searxng', searxng_url: 'http://localhost:8888' } },
    ]),
  )
})

test("a search API's key is typed and kept, never shown back", async () => {
  const sent = serve({ settings: { search: 'brave' }, keys: { brave: { tail: 'abcd', checked: 1 } } })
  expect(await screen.findByText('…abcd')).toBeInTheDocument()
  fireEvent.click(screen.getByRole('button', { name: 'Replace' }))
  fireEvent.change(screen.getByLabelText('Brave Search API key'), { target: { value: 'BSA-secret' } })
  fireEvent.click(screen.getByRole('button', { name: 'Keep in the keyring' }))
  await vi.waitFor(() =>
    expect(sent).toEqual([
      { url: expect.stringContaining('/api/local-web/key'), body: { provider: 'brave', key: 'BSA-secret' } },
    ]),
  )
})
