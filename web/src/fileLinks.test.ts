import { expect, test } from 'vitest'
import { fileLinkOf, folderOf } from './fileLinks'

const REPO = '/home/ann/code/silt'

test('a relative link is a file of the repository', () => {
  expect(fileLinkOf('docs/adr/0164-deep-research.md', REPO)).toEqual({
    path: 'docs/adr/0164-deep-research.md',
    lines: null,
    outside: false,
  })
  expect(fileLinkOf('./src/../src/lib.rs', REPO)?.path).toBe('src/lib.rs')
  expect(fileLinkOf('docs/a%20b.md', REPO)?.path).toBe('docs/a b.md')
})

test('lines come from a hash or a colon', () => {
  expect(fileLinkOf('src/lib.rs#L12', REPO)?.lines).toEqual({
    start: 12,
    end: 12,
  })
  expect(fileLinkOf('src/lib.rs#L12-L16', REPO)?.lines).toEqual({
    start: 12,
    end: 16,
  })
  expect(fileLinkOf('src/lib.rs#L12-16', REPO)?.lines).toEqual({
    start: 12,
    end: 16,
  })
  expect(fileLinkOf('src/lib.rs:12', REPO)).toEqual({
    path: 'src/lib.rs',
    lines: { start: 12, end: 12 },
    outside: false,
  })
  expect(fileLinkOf('src/lib.rs:12-16', REPO)?.lines).toEqual({
    start: 12,
    end: 16,
  })
  expect(fileLinkOf('src/lib.rs:12:5', REPO)?.lines).toEqual({
    start: 12,
    end: 12,
  })
})

test('an absolute path is found in the clone, a checkout of it, or the same folder elsewhere', () => {
  expect(fileLinkOf('/home/ann/code/silt/web/src/api.ts', REPO)?.path).toBe('web/src/api.ts')
  expect(fileLinkOf('file:///home/ann/code/silt/web/src/api.ts#L3', REPO)).toEqual({
    path: 'web/src/api.ts',
    lines: { start: 3, end: 3 },
    outside: false,
  })
  expect(fileLinkOf('/home/ann/code/silt/.silt/checkouts/fork-1/src/lib.rs', REPO)?.path).toBe('src/lib.rs')
  expect(fileLinkOf('/home/user/silt/crates/silt-crdt/src/lib.rs', REPO)?.path).toBe('crates/silt-crdt/src/lib.rs')
})

test("a Windows path is found in a Windows clone, whatever its slashes and its drive's case", () => {
  const repo = 'C:\\Users\\ann\\code\\silt'
  expect(fileLinkOf('C:\\Users\\ann\\code\\silt\\web\\src\\api.ts', repo)?.path).toBe('web/src/api.ts')
  expect(fileLinkOf('c:/users/ann/code/silt/web/src/api.ts:3', repo)).toEqual({
    path: 'web/src/api.ts',
    lines: { start: 3, end: 3 },
    outside: false,
  })
  expect(fileLinkOf('file:///C:/Users/ann/code/silt/web/src/api.ts#L3', repo)?.path).toBe('web/src/api.ts')
  expect(fileLinkOf('C:\\Users\\ann\\code\\silt\\.silt\\checkouts\\fork-1\\src\\lib.rs', repo)?.path).toBe('src/lib.rs')
  expect(fileLinkOf('D:\\work\\silt\\src\\lib.rs', repo)?.path).toBe('src/lib.rs')
  expect(fileLinkOf('C:\\Windows\\win.ini', repo)).toEqual({ path: 'C:/Windows/win.ini', lines: null, outside: true })
})

test("a macOS path, a file: URL or a home's path is found in the clone", () => {
  const repo = '/Users/ann/code/silt'
  expect(fileLinkOf('/Users/ann/code/silt/src/lib.rs:12', repo)?.path).toBe('src/lib.rs')
  expect(fileLinkOf('file:///Users/ann/code/silt/src/lib.rs', repo)?.path).toBe('src/lib.rs')
  expect(fileLinkOf('~/code/silt/src/lib.rs', repo)?.path).toBe('src/lib.rs')
  expect(fileLinkOf('~/code/silt/src/lib.rs', REPO)?.path).toBe('src/lib.rs')
  expect(fileLinkOf('~/.zshrc', repo)).toEqual({ path: '~/.zshrc', lines: null, outside: true })
})

test('a path outside the repository is still a file link, but one the thread lacks', () => {
  expect(fileLinkOf('/etc/passwd', REPO)).toEqual({
    path: '/etc/passwd',
    lines: null,
    outside: true,
  })
  expect(fileLinkOf('../../etc/passwd', REPO)?.outside).toBe(true)
  expect(fileLinkOf('/etc/passwd', null)?.outside).toBe(true)
})

test("URLs, anchors and folders aren't file links", () => {
  for (const href of [
    undefined,
    '',
    'https://example.com/a.md',
    'mailto:ann@example.com',
    'javascript:alert(1)',
    '#silt-date:2026-12-04',
    '//example.com/x',
    '?q=1',
    'docs/',
  ])
    expect(fileLinkOf(href, REPO)).toBeNull()
})

test("a file's own links start from its folder", () => {
  expect(fileLinkOf('0031-permalinks.md', REPO, folderOf('docs/adr/0164-deep-research.md'))?.path).toBe(
    'docs/adr/0031-permalinks.md',
  )
  expect(fileLinkOf('../guide/forks.md', REPO, 'docs/adr')?.path).toBe('docs/guide/forks.md')
  expect(folderOf('README.md')).toBe('')
})

test("a clone whose folder isn't named as the repository finds its own paths, and the repository's name finds others", () => {
  const clone = '/home/ann/code/silt-copy-code'
  const remote = 'github.com/Urcra/silt'
  expect(fileLinkOf('/home/ann/code/silt-copy-code/docs/guide/web-ui.md', clone, '', remote)?.path).toBe('docs/guide/web-ui.md')
  expect(fileLinkOf('/home/bob/silt/src/lib.rs', clone, '', remote)?.path).toBe('src/lib.rs')
  expect(fileLinkOf('/home/bob/silt/src/lib.rs', null, '', remote)?.path).toBe('src/lib.rs')
  expect(fileLinkOf('/etc/hosts', clone, '', remote)).toEqual({ path: '/etc/hosts', lines: null, outside: true })
})
