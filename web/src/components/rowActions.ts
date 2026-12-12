import { useState } from 'react'
import { useMenuAt } from '../ui'

/**
 * A row's thread menus, built only once someone reaches for them: on a hover, a focus, a right-click or a long press.
 * Building every row's menu up front was most of a long list's time. Once built they stay, so a dialog opened from
 * one outlives the menu.
 */
export function useRowActions() {
  const menu = useMenuAt()
  const [armed, setArmed] = useState<'built' | 'open' | null>(null)
  if (menu.at && !armed) setArmed('built')
  const arm = () => {
    if (!armed) setArmed('built')
  }
  return {
    armed,
    menu,
    handlers: { ...menu.handlers, onPointerEnter: arm, onFocus: arm },
    open: () => setArmed('open'),
  }
}

export type RowActions = ReturnType<typeof useRowActions>
