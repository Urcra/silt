// What Settings › Machines and the toasts share about machines over SSH (ADR 0108).

import type { ReactNode } from 'react'
import type { MachineFields } from './desktop'

/** `text` with each `quoted` part as code, as the desktop app writes commands and hosts in its reasons. */
export function withCode(text: string): ReactNode {
  return text.split('`').map((part, at) =>
    at % 2 === 1 ? (
      <code key={at} className="font-mono">
        {part}
      </code>
    ) : (
      part
    ),
  )
}

/** A machine's facts on one line, the empty ones left out. */
export function joined(parts: ReactNode[]): ReactNode {
  return parts.filter(Boolean).flatMap((part, at) => (at === 0 ? [part] : [' · ', part]))
}

function validDestination(destination: string): boolean {
  const [user, host] = destination.includes('@') ? destination.split(/@(.*)/s) : [undefined, destination]
  const plain = (part: string | undefined, extra = '') =>
    part !== undefined &&
    part !== '' &&
    !part.startsWith('-') &&
    [...part].every((char) => /[A-Za-z0-9._-]/.test(char) || extra.includes(char))
  return destination.length <= 255 && plain(host, ':') && (user === undefined || plain(user))
}

/** The same checks the desktop app makes, so the form says what it would refuse. */
export function machineProblem(
  fields: { name: string; destination: string; fallback?: string; port: string },
  taken: string[],
): string | undefined {
  const name = fields.name
  if (!name) return 'Give it a name'
  if (name.trim() !== name || [...name].length > 64 || !/^[\p{L}\p{N}._\- ]+$/u.test(name)) {
    return 'A name has letters, digits, spaces, dots, dashes or underscores'
  }
  if (taken.includes(name)) return 'Another machine has this name'
  if (!validDestination(fields.destination)) return 'Write the destination as user@host, or a Host from ~/.ssh/config'
  const fallback = fields.fallback ?? ''
  if (fallback !== '') {
    if (!validDestination(fallback)) return 'Write the fallback destination as user@host, or a Host from ~/.ssh/config'
    if (fallback === fields.destination) return 'The fallback destination must differ from the main destination'
  }
  if (fields.port !== '') {
    const port = Number(fields.port)
    if (!/^\d+$/.test(fields.port) || port < 1 || port > 65535) return 'A port is a number from 1 to 65535'
  }
  return undefined
}

export function fieldsOf(form: { name: string; destination: string; fallback?: string; port: string }): MachineFields {
  return {
    name: form.name,
    destination: form.destination,
    ...(form.fallback ? { fallback: form.fallback } : {}),
    port: form.port === '' ? null : Number(form.port),
  }
}
