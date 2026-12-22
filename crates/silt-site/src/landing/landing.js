{
  const frame = document.querySelector('.window iframe')
  const root = document.documentElement
  if (frame) {
    const tell = (said) => frame.contentWindow.postMessage(said, '*')
    const theme = () => tell({ siltTheme: root.dataset.theme || 'system' })
    let ready = false
    let wanted = null
    let unanswered
    const go = () => {
      tell({ siltGo: wanted })
      // A demo that went somewhere it can't come back from is started again.
      clearTimeout(unanswered)
      unanswered = setTimeout(() => {
        ready = false
        frame.src = frame.getAttribute('src')
      }, 1500)
    }
    addEventListener('message', (event) => {
      if (event.source !== frame.contentWindow) return
      if (event.data?.siltDemo === 'went') clearTimeout(unanswered)
      if (event.data?.siltDemo !== 'ready') return
      ready = true
      theme()
      if (wanted) go()
    })
    new MutationObserver(theme).observe(root, { attributeFilter: ['data-theme'] })
    const buttons = document.querySelectorAll('.tour button')
    for (const button of buttons) {
      button.addEventListener('click', () => {
        for (const other of buttons) other.setAttribute('aria-pressed', String(other === button))
        wanted = button.dataset.go
        if (ready) go()
      })
    }
  }
}
