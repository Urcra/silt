// The hosted app's and LAN/Tailscale listener's service worker (ADR 0028, ADR 0112):
// shows what the server or machine pushes, opens the thread a notification is about,
// and offers a one-tap offline switch between LAN and Tailscale when the current
// origin can't be reached.

const META_CACHE = 'silt-lan-meta-v1'
const META_KEY = '/__silt_lan_meta__.json'

self.addEventListener('message', (event) => {
  const data = event.data
  if (!data || data.type !== 'silt-lan-meta') return
  event.waitUntil(
    caches.open(META_CACHE).then((cache) =>
      cache.put(
        META_KEY,
        new Response(JSON.stringify(data.meta ?? null), {
          headers: { 'Content-Type': 'application/json' },
        }),
      ),
    ),
  )
})

function escapeHtml(text) {
  return String(text ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;')
}

function offlineFallbackPage(meta) {
  const via = meta?.via === 'tailscale' ? 'tailscale' : 'lan'
  const altUrl = via === 'tailscale' ? meta?.lan_url : meta?.tailscale_url
  if (!altUrl) return null
  const machine = escapeHtml(meta?.machine || 'this machine')
  const altLabel = via === 'tailscale' ? 'Open over local Wi-Fi' : 'Open over Tailscale'
  const reason =
    via === 'tailscale'
      ? `Couldn't reach ${machine} over Tailscale. Turn Tailscale on, or switch to local Wi-Fi if you're on the same network.`
      : `Couldn't reach ${machine} on local Wi-Fi. If you left home Wi-Fi, open it over Tailscale instead.`
  const html = `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Can't reach ${machine} · Silt</title>
<style>
  :root { color-scheme: light dark; }
  body { margin: 0; min-height: 100vh; display: flex; justify-content: center; align-items: flex-start; padding: 12vh 16px 48px; box-sizing: border-box; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; background: #faf9f6; color: #1c1917; }
  @media (prefers-color-scheme: dark) { body { background: #141312; color: #f5f4f0; } .lead { color: #a8a29e; } .secondary { background: #1f1e1c; color: #f5f4f0; border-color: #32302c; } }
  main { width: 100%; max-width: 400px; display: flex; flex-direction: column; gap: 16px; }
  .mark { font-weight: 600; font-size: 28px; letter-spacing: -0.04em; }
  h1 { font-size: 18px; font-weight: 500; margin: 0; }
  .lead { margin: 0; font-size: 14px; line-height: 1.5; color: #57534e; }
  .actions { display: flex; flex-direction: column; gap: 10px; margin-top: 4px; }
  a, button { display: inline-flex; align-items: center; justify-content: center; min-height: 44px; padding: 0 14px; border-radius: 4px; font-size: 14px; font-weight: 500; text-decoration: none; cursor: pointer; border: 1px solid transparent; }
  .primary { background: #c2410c; color: #ffffff; }
  .secondary { background: #f2f0eb; color: #1c1917; border-color: #d6d3cd; }
</style></head><body><main>
  <span class="mark" aria-hidden="true">silt</span>
  <h1>Can't reach ${machine}</h1>
  <p class="lead">${escapeHtml(reason)}</p>
  <div class="actions">
    <a class="primary" href="${escapeHtml(altUrl)}">${escapeHtml(altLabel)}</a>
    <button class="secondary" type="button" onclick="location.reload()">Try again</button>
  </div>
</main></body></html>`
  return new Response(html, {
    status: 503,
    headers: { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' },
  })
}

self.addEventListener('fetch', (event) => {
  if (event.request.mode !== 'navigate') return
  event.respondWith(
    fetch(event.request).catch(async (error) => {
      try {
        const cache = await caches.open(META_CACHE)
        const stored = await cache.match(META_KEY)
        if (stored) {
          const meta = await stored.json()
          const fallback = offlineFallbackPage(meta)
          if (fallback) return fallback
        }
      } catch {
        // Fall through to the browser's normal offline error.
      }
      throw error
    }),
  )
})

self.addEventListener('push', (event) => {
  const data = event.data ? event.data.json() : {}
  event.waitUntil(
    self.registration.showNotification(data.title ?? 'Silt', { body: data.body, tag: data.tag, data: { url: data.url } }),
  )
})

self.addEventListener('notificationclick', (event) => {
  event.notification.close()
  const url = new URL(event.notification.data?.url ?? '', self.registration.scope).toString()
  event.waitUntil(
    self.clients.matchAll({ type: 'window', includeUncontrolled: true }).then((windows) => {
      const open = windows.find((window) => window.url.startsWith(self.registration.scope))
      if (!open) return self.clients.openWindow(url)
      return open.focus().then(() => open.navigate(url))
    }),
  )
})
