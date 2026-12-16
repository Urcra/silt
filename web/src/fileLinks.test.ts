import { expect, test } from 'vitest'
import { fileLinkOf, folderOf, markdownUrlTransform } from './fileLinks'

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
  // A local clone folder named differently from the remote still resolves both local and cross-machine links.
  expect(
    fileLinkOf(
      'file:///home/ann/code/silt-work/docs/guide/hosted-app-and-phones.md',
      '/home/ann/code/silt-work',
      '',
      'github.com/Urcra/silt',
    ),
  ).toEqual({
    path: 'docs/guide/hosted-app-and-phones.md',
    lines: null,
    outside: false,
  })
  expect(
    fileLinkOf(
      'file:///Users/alice/silt/docs/guide/hosted-app-and-phones.md',
      '/home/ann/code/silt-work',
      '',
      'github.com/Urcra/silt',
    ),
  ).toEqual({
    path: 'docs/guide/hosted-app-and-phones.md',
    lines: null,
    outside: false,
  })
  // Windows file:// URIs match a Windows clone path regardless of drive-letter case.
  expect(fileLinkOf('file:///c:/Users/me/silt/src/lib.rs#L7', 'C:\\Users\\me\\silt')).toEqual({
    path: 'src/lib.rs',
    lines: { start: 7, end: 7 },
    outside: false,
  })
})

test('markdownUrlTransform keeps file:// URLs and still strips unsafe schemes', () => {
  expect(markdownUrlTransform('file:///home/ann/code/silt/README.md')).toBe('file:///home/ann/code/silt/README.md')
  expect(markdownUrlTransform('file://localhost/home/ann/code/silt/README.md#L3')).toBe(
    'file://localhost/home/ann/code/silt/README.md#L3',
  )
  expect(markdownUrlTransform('https://example.com')).toBe('https://example.com')
  expect(markdownUrlTransform('javascript:alert(1)')).toBe('')
  expect(markdownUrlTransform('data:text/html,hi')).toBe('')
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
