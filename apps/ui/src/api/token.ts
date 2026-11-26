/**
 * Token bridge for the local API guard.
 *
 * The legacy server generates a per-boot token and injects it into its own
 * /index.html together with a window.fetch wrapper that stamps the
 * X-TMZ-Token header on every /api/* call. Two ways to get the token here:
 *
 * 1. `window.__TMZ_TOKEN__` pre-set by the embedding host (parity driver
 *    with the Rust server, later the Tauri shell);
 * 2. the proxied legacy /index.html (dev against the Python backend).
 *
 * Either way the exact same fetch wrapper is installed.
 */
export async function bootstrapApiToken(legacyIndexUrl = '/legacy-index'): Promise<string | null> {
  const injected = window.__TMZ_TOKEN__
  const token =
    typeof injected === 'string' && injected !== ''
      ? injected
      : await fetchLegacyToken(legacyIndexUrl)
  if (!token) return null

  const original = window.fetch.bind(window)
  window.fetch = (input: RequestInfo | URL, init: RequestInit = {}) => {
    const url = new URL(
      typeof input === 'string' ? input : input instanceof Request ? input.url : String(input),
      location.href,
    )
    if (url.origin === location.origin && url.pathname.startsWith('/api/')) {
      const headers = new Headers(init.headers || (input instanceof Request ? input.headers : undefined))
      headers.set('X-TMZ-Token', token)
      init = { ...init, headers }
    }
    return original(input as RequestInfo, init)
  }
  return token
}

async function fetchLegacyToken(legacyIndexUrl: string): Promise<string | null> {
  try {
    const res = await fetch(legacyIndexUrl)
    if (!res.ok) return null
    const html = await res.text()
    const match = html.match(/const token="([^"]*)"/)
    const token = match?.[1]
    if (!token || token === 'TOKEN') return null
    return token
  } catch {
    return null
  }
}
