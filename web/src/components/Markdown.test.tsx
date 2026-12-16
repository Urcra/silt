import { fireEvent, render, screen, within } from '@testing-library/react'
import { expect, test, vi } from 'vitest'
import { FileLinks } from '../fileLinks'
import { Markdown } from './Markdown'

test("a message's Markdown renders, and its HTML and scripts don't", () => {
  const { container } = render(
    <Markdown
      text={[
        '**Done.** See `serve_blob` and [the docs](https://example.com).',
        '',
        '<script>window.hacked = true</script><img src=x onerror="window.hacked = true">',
        '',
        '| a | b |',
        '|---|---|',
        '| 1 | 2 |',
        '',
        '```rust',
        'fn main() {}',
        '```',
        '',
        '[bad](javascript:alert(1))',
      ].join('\n')}
    />,
  )
  expect(screen.getByText('Done.').tagName).toBe('STRONG')
  expect(screen.getByText('serve_blob').tagName).toBe('CODE')
  expect(screen.getByRole('link', { name: 'the docs' })).toHaveAttribute('rel', 'noreferrer noopener')
  expect(screen.getByRole('table')).toBeInTheDocument()
  expect(screen.getByText('rust')).toBeInTheDocument()
  expect(container.querySelector('script')).toBeNull()
  expect(container.querySelector('img')).toBeNull()
  expect(screen.getByText('bad').getAttribute('href') ?? '').not.toContain('javascript')
  expect((window as unknown as { hacked?: boolean }).hacked).toBeUndefined()
})

test("a code block's button copies just what the block holds", async () => {
  const writeText = vi.fn(() => Promise.resolve())
  Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })
  const { container } = render(
    <Markdown text={['Here it is:', '', '```markdown', '## Why', '', 'Because.', '```', '', '```', 'plain', '```'].join('\n')} />,
  )
  const block = within(container)
  const [fenced, plain] = block.getAllByRole('button', { name: 'copy code' })
  fireEvent.click(fenced!)
  expect(writeText).toHaveBeenLastCalledWith('## Why\n\nBecause.')
  expect(await block.findByRole('button', { name: 'copied' })).toBeInTheDocument()
  fireEvent.click(plain!)
  expect(writeText).toHaveBeenLastCalledWith('plain')
})

test('a link to a file of the thread opens it beside the conversation, and a modified click its page', () => {
  const open = vi.fn()
  render(
    <FileLinks.Provider value={{ thread: 'abc123', repo: '/home/ann/silt', remote: null, base: '', open }}>
      <Markdown text="See [the ADR](docs/adr/0164-deep-research.md), [lib.rs:12](/home/ann/silt/src/lib.rs#L12) and [the site](https://example.com)." />
    </FileLinks.Provider>,
  )
  const adr = screen.getByRole('link', { name: 'the ADR' })
  expect(adr.getAttribute('href')).toMatch(/\/t\/abc123\/files\/docs\/adr\/0164-deep-research\.md$/)
  fireEvent.click(adr)
  expect(open).toHaveBeenLastCalledWith({ path: 'docs/adr/0164-deep-research.md', lines: null, outside: false })
  fireEvent.click(screen.getByRole('link', { name: 'lib.rs:12' }))
  expect(open).toHaveBeenLastCalledWith({ path: 'src/lib.rs', lines: { start: 12, end: 12 }, outside: false })
  open.mockClear()
  fireEvent.click(adr, { ctrlKey: true })
  expect(open).not.toHaveBeenCalled()
  expect(screen.getByRole('link', { name: 'the site' })).toHaveAttribute('href', 'https://example.com')
})

test('a link to a Windows path or a file: URL opens the file rather than leaving for the new thread', () => {
  const open = vi.fn()
  render(
    <FileLinks.Provider value={{ thread: 'abc123', repo: 'C:\\Users\\ann\\silt', remote: null, base: '', open }}>
      <Markdown text="See [lib.rs](C:\Users\ann\silt\src\lib.rs) and [api.ts](file:///C:/Users/ann/silt/web/src/api.ts#L3)." />
    </FileLinks.Provider>,
  )
  const lib = screen.getByRole('link', { name: 'lib.rs' })
  expect(lib.getAttribute('href')).toMatch(/\/t\/abc123\/files\/src\/lib\.rs$/)
  fireEvent.click(lib)
  expect(open).toHaveBeenLastCalledWith({ path: 'src/lib.rs', lines: null, outside: false })
  fireEvent.click(screen.getByRole('link', { name: 'api.ts' }))
  expect(open).toHaveBeenLastCalledWith({ path: 'web/src/api.ts', lines: { start: 3, end: 3 }, outside: false })
})

test('a file: URL on macOS or Linux opens the file', () => {
  const open = vi.fn()
  render(
    <FileLinks.Provider value={{ thread: 'abc123', repo: '/Users/ann/silt', remote: null, base: '', open }}>
      <Markdown text="See [lib.rs](file:///Users/ann/silt/src/lib.rs) and [api.ts](file:///home/ann/silt/web/src/api.ts)." />
    </FileLinks.Provider>,
  )
  fireEvent.click(screen.getByRole('link', { name: 'lib.rs' }))
  expect(open).toHaveBeenLastCalledWith({ path: 'src/lib.rs', lines: null, outside: false })
  fireEvent.click(screen.getByRole('link', { name: 'api.ts' }))
  expect(open).toHaveBeenLastCalledWith({ path: 'web/src/api.ts', lines: null, outside: false })
})

test('an anchor in the page scrolls to its heading rather than leaving for the new thread', () => {
  const { container } = render(<Markdown text="[Why](#why)" />)
  const heading = document.createElement('h2')
  heading.id = 'why'
  container.append(heading)
  const scrolled = vi.fn()
  heading.scrollIntoView = scrolled
  const link = screen.getByRole('link', { name: 'Why' })
  expect(link).toHaveAttribute('href', '#why')
  expect(fireEvent.click(link)).toBe(false)
  expect(scrolled).toHaveBeenCalled()
})

test("a link that leads nowhere from the page isn't one", () => {
  const { container } = render(<Markdown text="[a path](C:\Users\ann\notes.md) and [a script](javascript:alert(1))" />)
  expect(within(container).queryByRole('link')).toBeNull()
  expect(within(container).getByText('a path')).toHaveAttribute('title', 'C:\\Users\\ann\\notes.md')
})

test('without a thread, a relative link stays as written', () => {
  const { container } = render(<Markdown text="[the ADR](docs/adr/0164-deep-research.md)" />)
  expect(within(container).getByRole('link', { name: 'the ADR' })).toHaveAttribute('href', 'docs/adr/0164-deep-research.md')
})
