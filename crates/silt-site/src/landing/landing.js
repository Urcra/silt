{
  const frame = document.querySelector('.window iframe')
  const root = document.documentElement
  if (frame) {
    const tell = (said) => frame.contentWindow.postMessage(said, '*')
    const theme = () => tell({ siltTheme: root.dataset.theme || 'system' })
    let ready = false
    let wanted = null
    addEventListener('message', (event) => {
      if (event.source !== frame.contentWindow || event.data?.siltDemo !== 'ready') return
      ready = true
      theme()
      if (wanted) tell({ siltGo: wanted })
    })
    new MutationObserver(theme).observe(root, { attributeFilter: ['data-theme'] })
    const buttons = document.querySelectorAll('.tour button')
    for (const button of buttons) {
      button.addEventListener('click', () => {
        for (const other of buttons) other.setAttribute('aria-pressed', String(other === button))
        wanted = button.dataset.go
        if (ready) tell({ siltGo: wanted })
      })
    }
  }
}
