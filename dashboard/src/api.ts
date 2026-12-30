export const phases = {
  draft: '草稿',
  analyzing: '分析',
  planning: '规划',
  gathering: '收集资料',
  generating: '解答',
  reviewing: '审核',
  revising: '修订',
  awaiting_approval: '等待审批',
  archived: '已归档',
} as const

type Phase = keyof typeof phases
export interface Assignment {
  id: string
  title: string
  phase: Phase | null
  paused: boolean
  running: boolean
}
export interface Artifact {
  name: string
  ext: string
  version: number
  file_name: string
}
export interface Workflow {
  meta: {
    id: string
    title: string
    phase: Phase
    paused: boolean
    revision: number
    updated_ms: number
    source: string
    checkpoint?: { node: string; artifact: Omit<Artifact, 'file_name'> }
  }
  running: boolean
  nodes: {
    id: string
    phase: Phase
    status: 'completed' | 'current' | 'pending' | 'awaiting_approval' | 'skipped'
  }[]
  artifacts: Artifact[]
  definition_error: string | null
}
export interface Diff {
  added: number
  removed: number
  lines: {
    kind: 'insert' | 'delete' | 'equal'
    old_line: number | null
    new_line: number | null
    text: string
  }[]
}
export type Approval = { id: string; workflow_id: string } & (
  | { kind: 'checkpoint'; node: string; output: string; summary: string }
  | { kind: 'tool'; request: { tool: string; target: string; args: unknown } }
)
export type Decision = { action: 'approve' | 'reject' } | { action: 'edit'; args: object }
export type Draft = { id: string; title: string; source: string; goal: boolean }

const root = '/api/workflows'
const workflow = (id: string) => `${root}/${encodeURIComponent(id)}`
const artifact = (id: string, file: string) => `${workflow(id)}/artifacts/${encodeURIComponent(file)}`

async function request(url: string, init: RequestInit) {
  const response = await fetch(url, { ...init, cache: 'no-store' })
  if (!response.ok) {
    const body = await response.json().catch(() => null)
    throw new Error(body?.error || `本机服务请求失败（${response.status}）`)
  }
  return response
}
async function get<T>(url: string, signal: AbortSignal): Promise<T> {
  return (await request(url, { signal })).json()
}
async function post(url: string, body: object) {
  await request(url, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
    signal: AbortSignal.timeout(15000),
  })
}

export const api = {
  list: (signal: AbortSignal) => get<Assignment[]>(root, signal),
  detail: (id: string, signal: AbortSignal) => get<Workflow>(workflow(id), signal),
  approvals: (signal: AbortSignal) => get<Approval[]>('/api/approvals', signal),
  text: async (id: string, file: string, signal: AbortSignal) =>
    (await request(artifact(id, file), { signal })).text(),
  diff: (id: string, name: string, from: number, to: number, signal: AbortSignal) =>
    get<Diff>(`${artifact(id, name)}/diff?from=${from}&to=${to}`, signal),
  docx: (id: string, file: string) => `${artifact(id, file)}/docx`,
  start: (draft: Draft) => post(root, draft),
  resume: (id: string) => post(`${workflow(id)}/resume`, {}),
  resolve: (id: string, decision: Decision) =>
    post(`/api/approvals/${encodeURIComponent(id)}/resolve`, decision),
}

export function message(error: unknown) {
  if (error instanceof TypeError) return '无法连接本机服务，请检查 jojo serve 是否已启动。'
  return error instanceof Error ? error.message : '操作失败，请刷新后重试。'
}
