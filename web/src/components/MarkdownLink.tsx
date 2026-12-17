import { type MouseEvent, type ReactNode, useContext } from 'react'
import { FileLinks, fileLinkOf, isLocalPath } from '../fileLinks'
import { appHref, filePath } from '../permalink'

function readable(href: string): string {
  try {
    return decodeURI(href)
  } catch {
    return href
  }
}

const LINK = 'text-accent-fg underline decoration-line-strong underline-offset-2 hover:text-fg-1'

/** A link in Markdown: one to a file of the thread opens it beside the conversation, where the page offers that. */
export function MarkdownLink({ href, children }: { href?: string; children?: ReactNode }) {
  const files = useContext(FileLinks)
  const file = files && fileLinkOf(href, files.repo, files.base, files.remote)
  if (files && file)
    return (
      <a
        // A modified or middle click opens the file's own page, as any link would.
        href={appHref(filePath(files.thread, file.path, undefined, file.lines ?? undefined))}
        title={file.path}
        className={LINK}
        onClick={(event) => {
          if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return
          event.preventDefault()
          files.open(file)
        }}
      >
        {children}
      </a>
    )
  // Blank, as react-markdown leaves an unsafe URL, it would lead to the new thread at `<base href="/">`; a path on a machine
  // leads nowhere from a page.
  if (!href || isLocalPath(href))
    return (
      <span title={href && readable(href)} className="underline decoration-line-strong decoration-dotted underline-offset-2">
        {children}
      </span>
    )
  const outside = /^https?:/.test(href)
  // At `<base href="/">` a bare `#heading` would lead to the new thread's page instead of down this one.
  const anchor = href.startsWith('#')
    ? (event: MouseEvent<HTMLAnchorElement>) => {
        if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return
        event.preventDefault()
        document.getElementById(decodeURIComponent(href.slice(1)))?.scrollIntoView()
      }
    : undefined
  return (
    <a href={href} className={LINK} onClick={anchor} {...(outside ? { target: '_blank', rel: 'noreferrer noopener' } : {})}>
      {children}
    </a>
  )
}
