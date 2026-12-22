// The diffs of real commits to Silt, which the demo's threads made. `git show <commit> --format=` prints each.

import type { Files } from './diff'
import digests from './patches/digests.diff?raw'
import finderFirst from './patches/finder-first.diff?raw'
import finderSecond from './patches/finder-second.diff?raw'
import finder from './patches/finder.diff?raw'
import importOffer from './patches/import-offer.diff?raw'
import iosZoom from './patches/ios-zoom.diff?raw'
import macSign from './patches/mac-sign.diff?raw'
import ports from './patches/ports.diff?raw'
import * as s from './script'

/** Each file of a diff, with what it holds now where the diff adds it whole. */
function filesOf(patch: string): Files {
  const parts = patch.split(/^(?=diff --git )/m).filter(Boolean)
  return Object.fromEntries(
    parts.map((part) => {
      const path = /^diff --git a\/(\S+)/.exec(part)?.[1] ?? ''
      const isNew = /^--- \/dev\/null$/m.test(part)
      const body = part.slice(part.indexOf('\n@@') + 1).split('\n')
      const after = body.filter((line) => line.startsWith('+')).map((line) => line.slice(1))
      return [path, { before: null, after: isNew ? `${after.join('\n')}\n` : null, patch: part }]
    }),
  )
}

export const PORTS = filesOf(ports)
export const DIGESTS = filesOf(digests)
export const FINDER = filesOf(finder)
export const FINDER_FIRST = filesOf(finderFirst)
export const FINDER_SECOND = filesOf(finderSecond)
export const ZOOM = filesOf(iosZoom)
export const SIGN = filesOf(macSign)
export const IMPORTS = filesOf(importOffer)

/** The files under any of `paths`. */
export const under = (files: Files, ...paths: string[]): Files =>
  Object.fromEntries(Object.entries(files).filter(([path]) => paths.some((start) => path.startsWith(start))))

/** The calls that made a file's change and their results: written whole, or edited a hunk at a time. */
export function making(files: Files, path: string, id: string): [s.Draft, s.Draft] {
  const { patch = '', after } = files[path]
  if (after !== null) return [s.wrote(id, path, after), s.answered(id, `File created successfully at: ${path}`)]
  const hunks = patch.split(/^@@.*$/m).slice(1)
  const side = (hunk: string, mark: '+' | '-') =>
    hunk
      .split('\n')
      .filter((line) => line.startsWith(mark))
      .map((line) => `${line.slice(1)}\n`)
      .join('')
  const edits = hunks.map((hunk) => ({ old_string: side(hunk, '-'), new_string: side(hunk, '+') }))
  const call = s.called({ id, name: 'MultiEdit', kind: 'edit', subject: path, input: { file_path: path, edits } })
  return [call, s.answered(id, `The file ${path} has been updated.`)]
}
