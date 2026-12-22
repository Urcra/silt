import { defineConfig, mergeConfig, type PluginOption } from 'vite'
import app from './vite.config.ts'

// The landing page's demo: the app from `src/`, built with an entry that answers its own API (`demo/daemon.ts`).
// It takes everything from the app's build but what its index.html asks for.
const PAGE_ONLY = new Set(['early-reads', 'thread-page-graph'])

const named = (plugin: PluginOption): string => (plugin && 'name' in plugin ? String(plugin.name) : '')

const { plugins = [], build, ...rest } = app
export default defineConfig(
  mergeConfig(rest, {
    root: 'demo',
    publicDir: '../public',
    plugins: plugins.filter((plugin) => !PAGE_ONLY.has(named(plugin))),
    build: { chunkSizeWarningLimit: build?.chunkSizeWarningLimit, outDir: '../demo-dist', emptyOutDir: true },
  }),
)
