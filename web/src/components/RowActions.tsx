import type { ThreadSummary } from '../api'
import { ContextMenu, Icon, Menu } from '../ui'
import type { RowActions } from './useRowActions'
import { useThreadMenu } from './ThreadMenu'

const DOTS = 'inline-flex items-center rounded-sm p-1 text-fg-2 hover:bg-surface-2 hover:text-fg-1'

/**
 * What `useRowActions` arms: a ⋯ menu in a span of class `dots`, when given, the right-click menu and the dialogs. Until
 * armed, the ⋯ is a plain button that looks the same, which builds the menu and opens it.
 */
export function ThreadActions({
  thread,
  title,
  actions,
  dots,
}: {
  thread: ThreadSummary
  title: string
  actions: RowActions
  dots?: string
}) {
  const label = `actions for ${title}`
  if (!actions.armed) {
    return dots ? (
      <span className={dots}>
        <div className="relative inline-block">
          <button
            type="button"
            aria-haspopup="menu"
            aria-expanded={false}
            aria-label={label}
            onClick={actions.open}
            className={DOTS}
          >
            <Icon name="more" />
          </button>
        </div>
      </span>
    ) : null
  }
  return <Built thread={thread} label={label} actions={actions} dots={dots} />
}

function Built({ thread, label, actions, dots }: { thread: ThreadSummary; label: string; actions: RowActions; dots?: string }) {
  const { items, dialogs } = useThreadMenu(thread)
  const { menu } = actions
  return (
    <>
      {dots && (
        <span className={dots}>
          <Menu label={label} trigger={<Icon name="more" />} items={items} defaultOpen={actions.armed === 'open'} />
        </span>
      )}
      {menu.at && <ContextMenu label={label} items={items} at={menu.at} onClose={menu.close} />}
      {dialogs}
    </>
  )
}
