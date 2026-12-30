import { useCallback, useEffect, useState } from 'react'
import { api, message, phases, type Approval, type Assignment, type Workflow } from './api'

type Payload = {
  node?: string
  phase?: keyof typeof phases
  kind?: string
  tool?: string
  total_tokens?: number
  is_error?: boolean
}
export interface Activity {
  type: string
  timestamp: number
  workflow_id: string | null
  data: Payload
}

export function description({ type, data }: Activity): string | undefined {
  switch (type) {
    case 'workflow:state':
      return '流水线已启动'
    case 'workflow:completed':
      return '作业已归档'
    case 'workflow:paused':
      return '作业已暂停'
    case 'workflow:failed':
      return '执行失败，请检查工件与流水线'
    case 'node:state':
      return `进入${data.phase ? phases[data.phase] : data.node}阶段`
    case 'tool:started':
      return `调用工具 ${data.tool}`
    case 'tool:finished':
      return `工具 ${data.tool} ${data.is_error ? '执行失败' : '执行完成'}`
    case 'approval:requested':
      return data.kind === 'tool' ? '等待工具审批' : '等待节点审批'
    case 'approval:resolved':
      return '审批决定已送达'
    case 'agent:usage':
      return `本轮使用 ${data.total_tokens} tokens`
    case 'stream:lagged':
      return '遗漏了部分事件，正在刷新状态'
  }
}

// 只把可读的节点/审批/用量事件放入时间线。高频 token 不引发 React 重绘。
function useFeed(refresh: () => void) {
  const [connected, setConnected] = useState(false)
  const [events, setEvents] = useState<Activity[]>([])
  useEffect(() => {
    let stopped = false
    let attempts = 0
    let socket: WebSocket
    let reconnect: number
    let pending: number | undefined
    const invalidate = () => {
      if (pending !== undefined) return
      pending = window.setTimeout(() => {
        pending = undefined
        refresh()
      }, 80)
    }
    function connect() {
      const url = new URL('/ws/events', window.location.href)
      url.protocol = location.protocol === 'https:' ? 'wss:' : 'ws:'
      socket = new WebSocket(url)
      socket.onopen = () => {
        if (stopped) return
        attempts = 0
        setConnected(true)
        invalidate()
      }
      socket.onmessage = ({ data }) => {
        if (stopped) return
        let event: Activity
        try {
          event = JSON.parse(data)
        } catch {
          return
        }
        if (!event?.data || !Number.isFinite(event.timestamp) || !description(event)) return
        setEvents((previous) => [event, ...previous].slice(0, 200))
        if (!event.type.startsWith('agent:')) invalidate()
      }
      socket.onclose = () => {
        if (stopped) return
        setConnected(false)
        invalidate()
        reconnect = window.setTimeout(connect, Math.min(1000 * 2 ** attempts++, 10000))
      }
    }
    connect()
    const poll = window.setInterval(() => {
      if (socket.readyState !== WebSocket.OPEN) refresh()
    }, 4000)
    window.addEventListener('focus', invalidate)
    return () => {
      stopped = true
      window.removeEventListener('focus', invalidate)
      window.clearTimeout(pending)
      window.clearTimeout(reconnect)
      window.clearInterval(poll)
      socket.close()
    }
  }, [refresh])
  return { connected, events }
}

export function useWorkspace() {
  const [items, setItems] = useState<Assignment[] | null>(null)
  const [approvals, setApprovals] = useState<Approval[]>([])
  const [current, select] = useState('')
  const [detail, setDetail] = useState<Workflow>()
  const [listError, setListError] = useState('')
  const [detailError, setDetailError] = useState('')
  const [revision, setRevision] = useState(0)
  const refresh = useCallback(() => setRevision((v) => v + 1), [])
  const feed = useFeed(refresh)

  useEffect(() => {
    const { signal, abort } = controller()
    Promise.all([api.list(signal), api.approvals(signal)])
      .then(([list, tickets]) => {
        if (signal.aborted) return
        setItems(list)
        setApprovals(tickets)
        setListError('')
        select((old) =>
          list.some((a) => a.id === old) ? old : (tickets[0]?.workflow_id ?? list[0]?.id ?? ''),
        )
      })
      .catch((e) => {
        if (!signal.aborted) setListError(message(e))
      })
    return abort
  }, [revision])

  useEffect(() => {
    if (!current) {
      setDetail(undefined)
      setDetailError('')
      return
    }
    const { signal, abort } = controller()
    setDetailError('')
    api
      .detail(current, signal)
      .then((data) => {
        if (!signal.aborted) setDetail(data)
      })
      .catch((e) => {
        if (!signal.aborted) {
          setDetail(undefined)
          setDetailError(message(e))
        }
      })
    return abort
  }, [current, revision])

  return {
    ...feed,
    items,
    current,
    select,
    refresh,
    approvals,
    resolved: (id: string) => setApprovals((list) => list.filter((ticket) => ticket.id !== id)),
    detail: detail?.meta.id === current ? detail : undefined,
    error: listError || detailError,
  }
}

// 切换作业和刷新时取消旧请求，避免晚到的快照覆盖新选择。
function controller() {
  const controller = new AbortController()
  return { signal: controller.signal, abort: () => controller.abort() }
}
