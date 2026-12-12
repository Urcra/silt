import { type DetailsHTMLAttributes, type ReactNode, useState } from 'react'

/**
 * A `<details>` whose body is drawn only once it's first opened, then kept. A thread's folded work is most of what
 * its rows hold: drawn while closed, it was most of a switch between threads and most of a long thread's nodes.
 */
export function Fold({
  open = false,
  summary,
  children,
  onToggle,
  ...props
}: Omit<DetailsHTMLAttributes<HTMLDetailsElement>, 'children'> & { summary: ReactNode; children: ReactNode }) {
  const [opened, setOpened] = useState(open)
  if (open && !opened) setOpened(true)
  return (
    <details
      open={open}
      onToggle={(event) => {
        onToggle?.(event)
        if (event.currentTarget.open) setOpened(true)
      }}
      {...props}
    >
      {summary}
      {opened && children}
    </details>
  )
}
