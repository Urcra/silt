import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, expect, test, vi } from 'vitest'
import type { SignInAsked } from '../api'
import { SignInCard } from './Agent'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

const THREAD = '0123456789abcdef0123456789abcdef'

function posts() {
  const sent: [string, unknown][] = []
  vi.stubGlobal(
    'fetch',
    vi.fn(async (path: string, init?: RequestInit) => {
      sent.push([path, init?.body ? JSON.parse(String(init.body)) : null])
      return new Response(JSON.stringify('ok'), { status: 200 })
    }),
  )
  return sent
}

const methods: SignInAsked['methods'] = [
  { id: 'claude-ai-login', name: 'Claude Subscription', description: 'Use Claude subscription', by_agent: false },
  { id: 'console-login', name: 'Anthropic Console', description: null, by_agent: false },
]

const plain: SignInAsked = { methods, running: null, failed: null, sandboxed: false, asked_again: false }

const copilot = {
  ...plain,
  methods: ['github', 'session'].map((id) => ({ id: `silt-copilot-${id}`, name: id, description: null, by_agent: false })),
}

test('Copilot waits for a choice and offers Keychain only when a saved account is known', async () => {
  const sent = posts()
  const { rerender } = render(<SignInCard thread={THREAD} agent="Copilot" asked={copilot} />)
  expect(screen.queryByText('Use saved sign-in')).not.toBeInTheDocument()
  expect(sent).toEqual([])
  fireEvent.click(screen.getByText('Sign in with GitHub'))
  const path = `/api/threads/${THREAD}/agent/sign-in/copilot`
  await waitFor(() => expect(sent).toEqual([[path, { method: 'github' }]]))
  const saved = { ...copilot.methods[0], id: 'silt-copilot-saved' }
  rerender(<SignInCard thread={THREAD} agent="Copilot" asked={{ ...copilot, methods: [saved, ...copilot.methods] }} />)
  await waitFor(() => expect(screen.getByText('Use saved sign-in')).toBeEnabled())
  fireEvent.click(screen.getByText('Use saved sign-in'))
  await waitFor(() => expect(sent).toContainEqual([path, { method: 'saved' }]))
})

test('a session token is cleared even on rejection and never sent as a sign-in code', async () => {
  const fetch = vi.fn(async () => new Response(JSON.stringify({ error: 'Token refused' }), { status: 400 }))
  vi.stubGlobal('fetch', fetch)
  render(<SignInCard thread={THREAD} agent="Copilot" asked={{ ...copilot, failed: 'Keychain unavailable' }} />)
  expect(screen.getByText('Keychain unavailable')).toBeInTheDocument()
  fireEvent.click(screen.getByText('Use a session token'))
  const input = screen.getByLabelText('Copilot Requests token')
  expect(input).toHaveAttribute('type', 'password')
  fireEvent.change(input, { target: { value: 'github_pat_synthetic' } })
  fireEvent.click(screen.getByText('Use token'))
  expect(input).toHaveValue('')
  expect(await screen.findByRole('alert')).toHaveTextContent('Token refused')
  expect(fetch).toHaveBeenCalledWith(
    `/api/threads/${THREAD}/agent/sign-in/copilot`,
    expect.objectContaining({
      body: JSON.stringify({ method: 'session', token: 'github_pat_synthetic' }),
    }),
  )
})

test('paired phones never offer a token input', () => {
  const meta = document.createElement('meta')
  meta.name = 'silt-served-by'
  meta.content = 'lan'
  document.head.append(meta)
  try {
    render(<SignInCard thread={THREAD} agent="Copilot" asked={copilot} />)
    expect(screen.getByText(/on the Mac running Copilot/)).toBeInTheDocument()
    expect(screen.queryByRole('button')).not.toBeInTheDocument()
  } finally {
    meta.remove()
  }
})

test('offers each way the agent lists to sign in, and says why the last one failed', async () => {
  const sent = posts()
  render(
    <SignInCard
      thread={THREAD}
      agent="Claude"
      asked={{ ...plain, failed: 'the sign-in ended without signing Claude in: Invalid code' }}
    />,
  )
  expect(screen.getByText('Claude needs you to sign in')).toBeInTheDocument()
  expect(screen.getByText(/Invalid code/)).toBeInTheDocument()
  fireEvent.click(screen.getByRole('button', { name: 'Anthropic Console' }))
  await waitFor(() => expect(sent).toContainEqual([`/api/threads/${THREAD}/agent/sign-in`, { method: 'console-login' }]))
})

test("shows the sign-in's page and takes the code it gives back", async () => {
  const sent = posts()
  const running = {
    method: 'claude-ai-login',
    link: 'https://claude.com/cai/oauth/authorize?state=x',
    code: null,
    asks_code: true,
    code_sent: false,
    tail: 'Paste code here if prompted >',
  }
  render(<SignInCard thread={THREAD} agent="Claude" asked={{ ...plain, running }} />)
  const page = screen.getByRole('link', { name: 'Open claude.com' })
  expect(page).toHaveAttribute('href', running.link)
  expect(page).toHaveAttribute('target', '_blank')
  fireEvent.change(screen.getByLabelText('code from the sign-in page'), { target: { value: '  abc#123 ' } })
  fireEvent.click(screen.getByRole('button', { name: 'Sign in' }))
  await waitFor(() => expect(sent).toContainEqual([`/api/threads/${THREAD}/agent/sign-in/code`, { code: 'abc#123' }]))
  fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
  await waitFor(() => expect(sent.map(([path]) => path)).toContain(`/api/threads/${THREAD}/agent/sign-in/cancel`))
})

test("shows a device flow's code to enter, and offers no link but https", () => {
  posts()
  const device = {
    method: 'copilot-login',
    link: 'https://github.com/login/device',
    code: 'WDJB-MJH7',
    asks_code: false,
    code_sent: false,
    tail: '',
  }
  const { rerender } = render(<SignInCard thread={THREAD} agent="Copilot" asked={{ ...plain, running: device }} />)
  expect(screen.getByTestId('sign-in-code')).toHaveTextContent('WDJB-MJH7')
  expect(screen.getByText('Waiting for the sign-in to finish')).toBeInTheDocument()
  expect(screen.queryByLabelText('code from the sign-in page')).not.toBeInTheDocument()
  rerender(
    <SignInCard thread={THREAD} agent="Copilot" asked={{ ...plain, running: { ...device, link: 'javascript:alert(1)' } }} />,
  )
  expect(screen.queryByRole('link')).not.toBeInTheDocument()
})

test('in the sandbox, says the sign-in is its own and that its commands can read it, and once why it asks again', () => {
  posts()
  const { rerender } = render(<SignInCard thread={THREAD} agent="Claude" asked={{ ...plain, sandboxed: true }} />)
  expect(screen.getByText(/keeps a sign-in of its own, apart from your Claude's/)).toBeInTheDocument()
  expect(screen.getByText(/can read this sign-in/)).toBeInTheDocument()
  expect(screen.queryByText(/no longer does/)).not.toBeInTheDocument()
  rerender(<SignInCard thread={THREAD} agent="Claude" asked={{ ...plain, sandboxed: true, asked_again: true }} />)
  expect(screen.getByText(/used to keep a token for Claude in the sandbox, and no longer does/)).toBeInTheDocument()
  rerender(<SignInCard thread={THREAD} agent="Claude" asked={plain} />)
  expect(screen.queryByText(/can read this sign-in/)).not.toBeInTheDocument()
})
