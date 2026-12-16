// Links in an agent's reply to files of its thread, which open beside the conversation rather than leave the page.

import { createContext } from 'react'
import { defaultUrlTransform } from 'react-markdown'
import { type LineRange, parseLines } from './permalink'

const WINDOWS_DRIVE = /^[A-Za-z]:\//

/**
 * Preserves `file://` URLs through `react-markdown`'s sanitizer so `MarkdownLink` can open links to the
 * thread's files; every other scheme goes through `defaultUrlTransform`.
 */
export function markdownUrlTransform(url: string): string {
  const trimmed = url.trim()
  if (/^file:\/\/(?:localhost)?\//i.test(trimmed)) return trimmed
  return defaultUrlTransform(url)
}

function slashed(path: string): string {
  return path.replace(/\\/g, '/').replace(/^\/([A-Za-z]:\/)/, '$1')
}

function hasPrefix(path: string, root: string): boolean {
  const prefix = `${root}/`
  if (WINDOWS_DRIVE.test(root)) return path.slice(0, prefix.length).toLowerCase() === prefix.toLowerCase()
  return path.startsWith(prefix)
}

export interface FileLink {
  /** The file's path in the thread's repository, `/`-separated. */
  path: string
  lines: LineRange | null
  /** The link names a file outside the repository, which the thread can't have. */
  outside: boolean
}

/** A path relative to `base` without `.` and `..`, or null where `..` climbs above the root. */
function normalized(path: string, base: string): string | null {
  const parts: string[] = base ? base.split('/') : []
  for (const part of path.split('/')) {
    if (part === '' || part === '.') continue
    if (part === '..') {
      if (parts.length === 0) return null
      parts.pop()
    } else parts.push(part)
  }
  return parts.join('/')
}

/** An absolute path within `repo`, its clone or one of its managed checkouts, as a path in the repository. */
function inRepo(path: string, repo: string | null, remote?: string | null): string | null {
  const checkout = /\/\.silt\/checkouts\/[^/]+\/(.+)$/.exec(path)
  if (checkout) return checkout[1]
  const roots = [repo, remote]
    .filter((value): value is string => Boolean(value))
    .map((value) => slashed(value).replace(/\/+$/, ''))
  for (const root of roots) {
    if (hasPrefix(path, root)) return path.slice(root.length + 1)
  }
  // An agent on another machine names the clone where it is there; its folder's name is usually the same.
  for (const root of roots) {
    const name = root.slice(root.lastIndexOf('/') + 1)
    const at = name ? path.indexOf(`/${name}/`) : -1
    if (at >= 0) return path.slice(at + name.length + 2)
  }
  return null
}

/**
 * The file `href` names, as an agent writes a link to one: `docs/a.md`, `./src/lib.rs#L12`, `src/lib.rs:12-16`, or an
 * absolute path in the thread's clone (`repo`) or a checkout of it. `base` is the folder a relative link starts from,
 * the repository's root for a reply. Null for anything else: a URL, an anchor in the page, a query.
 */
export function fileLinkOf(href: string | undefined, repo: string | null, base = '', remote?: string | null): FileLink | null {
  if (!href) return null
  let rest = href.trim()
  const file = /^file:\/\/(?:localhost)?(\/.*)$/i.exec(rest)
  if (file) rest = file[1]
  else if (/^[a-z][a-z0-9+.-]*:/i.test(rest) || /^(#|\/\/|\?)/.test(rest)) return null
  const hash = rest.indexOf('#')
  let lines = hash < 0 ? null : parseLines(rest.slice(hash + 1).replace(/^L(\d+)-(\d+)$/, 'L$1-L$2'))
  rest = (hash < 0 ? rest : rest.slice(0, hash)).replace(/\?.*$/, '')
  // `path:12`, `path:12-16` or `path:12:5`, as agents write a place in a file.
  const place = /:(\d+)(?:-(\d+)|:\d+)?$/.exec(rest)
  if (place && !/^\/?[A-Za-z]$/.test(rest.slice(0, place.index))) {
    lines ??= parseLines(place[2] ? `L${place[1]}-L${place[2]}` : `L${place[1]}`)
    rest = rest.slice(0, place.index)
  }
  try {
    rest = decodeURIComponent(rest)
  } catch {
    return null
  }
  rest = slashed(rest)
  if (!rest || rest.endsWith('/')) return null
  if (rest.startsWith('/') || WINDOWS_DRIVE.test(rest)) {
    const found = inRepo(rest, repo, remote)
    const path = found === null ? null : normalized(found, '')
    return path ? { path, lines, outside: false } : { path: rest, lines, outside: true }
  }
  const path = normalized(rest, base)
  return path ? { path, lines, outside: false } : { path: rest, lines, outside: true }
}

/** The folder a file is in, as the `base` its own relative links start from. */
export function folderOf(path: string): string {
  const at = path.lastIndexOf('/')
  return at < 0 ? '' : path.slice(0, at)
}

/** Where links to a thread's files open: beside the conversation, on its page (absent elsewhere, as in a doc). */
export const FileLinks = createContext<{
  thread: string
  /** The thread's clone on this machine, which absolute paths in links start with. */
  repo: string | null
  /** The thread's repository identity (e.g. `github.com/org/repo`), for cross-machine folder-name fallback. */
  remote?: string | null
  /** The folder relative links start from: the repository's root, or the folder of the file shown. */
  base: string
  open: (link: FileLink) => void
} | null>(null)
