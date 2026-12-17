// Links in an agent's reply to files of its thread, which open beside the conversation rather than leave the page.

import { createContext } from 'react'
import { type LineRange, parseLines } from './permalink'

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

/** A Windows path from its drive's root: `C:\Users\…` or `C:/Users/…`, its `\` encoded as Markdown hands it on. */
const DRIVE = /^[a-z]:(?:[\\/]|%5c)/i

/** Whether `href` names a file on a machine rather than a URL: a `file:` URL or a Windows path. */
export function isLocalPath(href: string): boolean {
  return /^file:/i.test(href) || DRIVE.test(href)
}

/**
 * An absolute path within `repo`, the thread's clone, or one of its managed checkouts, as a path in the repository.
 * `remote` is the repository's name, as `github.com/acme/api`.
 */
function inRepo(path: string, repo: string | null, remote: string | null): string | null {
  const checkout = /\/\.silt\/checkouts\/[^/]+\/(.+)$/.exec(path)
  if (checkout) return checkout[1]
  const roots = [repo, remote].flatMap((root) => (root ? [root.replace(/\\/g, '/').replace(/\/+$/, '')] : []))
  for (const root of roots) {
    // Windows doesn't tell `C:/Users` from `c:/users`.
    const within = DRIVE.test(path) ? path.toLowerCase().startsWith(`${root.toLowerCase()}/`) : path.startsWith(`${root}/`)
    if (within) return path.slice(root.length + 1)
  }
  // An agent on another machine names the clone where it is there. Its folder is usually named as this clone's is,
  // or as the repository.
  for (const root of roots) {
    const name = root.slice(root.lastIndexOf('/') + 1)
    const at = name ? path.indexOf(`/${name}/`) : -1
    if (at >= 0) return path.slice(at + name.length + 2)
  }
  return null
}

/**
 * The file `href` names, as an agent writes a link to one: `docs/a.md`, `./src/lib.rs#L12`, `src/lib.rs:12-16`, or an
 * absolute path in the thread's clone (`repo`) or a checkout of it, Windows' (`C:\…`) and a home's (`~/…`) too. `base` is the folder a relative link starts from,
 * the repository's root for a reply. Null for anything else: a URL, an anchor in the page, a query.
 */
export function fileLinkOf(
  href: string | undefined,
  repo: string | null,
  base = '',
  remote: string | null = null,
): FileLink | null {
  if (!href) return null
  let rest = href.trim()
  const file = /^file:\/\/(?:localhost)?(\/.*)$/i.exec(rest)
  if (file) rest = file[1].replace(/^\/([a-z]:\/)/i, '$1')
  else if (!DRIVE.test(rest) && (/^[a-z][a-z0-9+.-]*:/i.test(rest) || /^(#|\/\/|\?)/.test(rest))) return null
  const hash = rest.indexOf('#')
  let lines = hash < 0 ? null : parseLines(rest.slice(hash + 1).replace(/^L(\d+)-(\d+)$/, 'L$1-L$2'))
  rest = (hash < 0 ? rest : rest.slice(0, hash)).replace(/\?.*$/, '')
  // `path:12`, `path:12-16` or `path:12:5`, as agents write a place in a file.
  const place = /:(\d+)(?:-(\d+)|:\d+)?$/.exec(rest)
  if (place) {
    lines ??= parseLines(place[2] ? `L${place[1]}-L${place[2]}` : `L${place[1]}`)
    rest = rest.slice(0, place.index)
  }
  try {
    rest = decodeURIComponent(rest)
  } catch {
    return null
  }
  rest = rest.replace(/\\/g, '/')
  if (!rest || rest.endsWith('/')) return null
  const home = rest.startsWith('~/')
  if (rest.startsWith('/') || DRIVE.test(rest) || home) {
    // A home's own folder is unknown here, but the clone's folder's name usually finds the repository in it.
    const found = inRepo(home ? rest.slice(1) : rest, repo, remote)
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
  /** The repository's name, as `github.com/acme/api`, whose last part names the clone elsewhere too. */
  remote: string | null
  /** The folder relative links start from: the repository's root, or the folder of the file shown. */
  base: string
  open: (link: FileLink) => void
} | null>(null)
