import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

// Legacy Python API target. The parity harness and dev workflow both boot the
// legacy server (tests/parity/scripts/legacy_server.py) and point this proxy
// at it, so the React shell consumes the exact same API as the Qt WebView.
const legacyTarget = `http://127.0.0.1:${process.env.TMZ_LEGACY_PORT ?? '8765'}`

// local_api_guard rejects any request whose Host is not 127.0.0.1:<legacy port>
// and whose Origin does not match it, so the proxy rewrites Host and strips
// the cross-origin Origin header on every forwarded request.
const stripOrigin = (proxy: import('http-proxy').Server) => {
  proxy.on('proxyReq', (proxyReq: import('http').ClientRequest) => {
    proxyReq.removeHeader('origin')
  })
}

const proxy: Record<string, object> = {
  '/api': { target: legacyTarget, changeOrigin: true, configure: stripOrigin },
  '/legacy-index': {
    target: legacyTarget,
    changeOrigin: true,
    configure: stripOrigin,
    rewrite: (path: string) => path.replace(/^\/legacy-index/, '/index.html'),
  },
}

export default defineConfig({
  plugins: [react()],
  server: { proxy },
  preview: { proxy },
})
