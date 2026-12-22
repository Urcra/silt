{
  // Draws what the agent does on the sandbox's map: from the agent to where it wants to go, as far as it gets.
  const figure = document.querySelector('.sbx')
  const map = figure?.querySelector('.map')
  if (map) {
    const wire = map.querySelector('.wire')
    const [path, dot] = [wire.querySelector('path'), wire.querySelector('circle')]
    const at = (name) => map.querySelector(`[data-at=${name}]`)
    const ENDS = { model: 'yes', crate: 'yes', prod: 'no', keys: 'no', port: 'ask' }
    const buttons = figure.querySelectorAll('.cases button')
    let shown = 'model'

    const middle = (element) => {
      const [box, frame] = [element.getBoundingClientRect(), map.getBoundingClientRect()]
      return {
        x: box.x - frame.x + box.width / 2,
        y: box.y - frame.y + box.height / 2,
        left: box.x - frame.x,
        right: box.right - frame.x,
        top: box.y - frame.y,
        bottom: box.bottom - frame.y,
      }
    }
    const draw = () => {
      const [agent, gate, target] = [middle(at('agent')), middle(at('gate')), middle(at(shown))]
      const stacked = gate.top > agent.bottom
      let line
      let end
      if (shown === 'keys' || shown === 'port') {
        // Up through the sandbox's wall, clear of its name.
        const wall = middle(map.querySelector('.box')).top
        const x = agent.left + 180
        line = `M${x} ${agent.top}V${wall - (shown === 'keys' ? 2 : 0)}`
        end = shown === 'keys' ? [x, wall - 2] : [target.x, target.bottom]
        if (shown === 'port') line += `C${x} ${wall - 24} ${target.x} ${wall - 20} ${target.x} ${target.bottom}`
      } else if (stacked) {
        const x = agent.right - 28
        line = `M${x} ${agent.bottom}V${gate.top}`
        end = shown === 'prod' ? [x, gate.top] : [target.right - 12, target.y]
        if (shown !== 'prod') line += `M${x} ${gate.bottom}V${target.y}H${target.right - 12}`
      } else {
        const y = Math.min(Math.max(agent.y, gate.top + 20), gate.bottom - 20)
        const half = (gate.right + target.left) / 2
        line = `M${agent.right} ${agent.y}C${gate.left - 20} ${agent.y} ${gate.left - 20} ${y} ${gate.left} ${y}`
        end = shown === 'prod' ? [gate.left, y] : [target.left, target.y]
        if (shown !== 'prod') line += `M${gate.right} ${y}C${half} ${y} ${half} ${target.y} ${target.left} ${target.y}`
      }
      path.setAttribute('d', line)
      dot.setAttribute('cx', end[0])
      dot.setAttribute('cy', end[1])
    }
    const show = (name) => {
      shown = name
      figure.dataset.ends = ENDS[name]
      for (const button of buttons) button.setAttribute('aria-pressed', String(button.dataset.case === name))
      for (const story of figure.querySelectorAll('[data-story]')) story.hidden = story.dataset.story !== name
      for (const place of map.querySelectorAll('[data-at]')) place.classList.toggle('on', place.dataset.at === name)
      draw()
      if (matchMedia('(prefers-reduced-motion: reduce)').matches) return
      path.animate([{ strokeDasharray: '1 1', strokeDashoffset: 1 }, { strokeDasharray: '1 1', strokeDashoffset: 0 }], {
        duration: 700,
        easing: 'ease-out',
      })
      dot.animate([{ opacity: 0 }, { opacity: 0, offset: 0.99 }, { opacity: 1 }], 700)
    }
    for (const button of buttons) button.addEventListener('click', () => show(button.dataset.case))
    new ResizeObserver(draw).observe(map)
    document.fonts?.ready.then(draw)
    show(shown)
  }
}
