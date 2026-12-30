import { defineConfig } from 'vite'

// 保留浏览器的 Host 与 Origin，REST、WebSocket 均经过本机同源代理。
export default defineConfig(() => {
  const port = Number(process.env.JOJO_SERVER_PORT ?? 8787)
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    throw new Error('JOJO_SERVER_PORT 须为有效的本机端口')
  }
  const target = `http://127.0.0.1:${port}`
  const local = {
    host: '127.0.0.1',
    cors: false,
    proxy: {
      '/api/': { target, changeOrigin: false },
      '/ws/events': { target, ws: true, changeOrigin: false },
    },
  }
  return { server: local, preview: local, esbuild: { jsx: 'automatic' as const } }
})
