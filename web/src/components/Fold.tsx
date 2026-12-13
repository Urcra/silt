import { type ReactNode, useState } from 'react'

/**
 * A `<details>` whose body is drawn only while it's open. A long thread's settled turns and runs are folded, and a
 * closed `<details>` still holds all it folds: the longest thread's page held 145,000 nodes, its tools' images each
 * read as they mounted unseen (#682).
 */
export function Fold({
  open: opened = false,
  summary,
  children,
  ...props
}: {
  open?: boolean
  summary: ReactNode
  children: ReactNode
  className?: string
  'data-testid'?: string
}) {
  const [open, setOpen] = useState(opened)
  return (
    <details {...props} open={open} onToggle={(event) => setOpen(event.currentTarget.open)}>
      {summary}
      {open && children}
    </details>
  )
}
