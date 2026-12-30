import { useEffect, useRef, useState, type ReactNode } from 'react'
import { Check, FilePlus2, Pause, ShieldCheck, X } from 'lucide-react'
import { api, message, type Approval, type Draft } from './api'

interface Actions {
  close: () => void
  refresh: () => void
  select: (id: string) => void
}

function Dialog({
  title,
  icon,
  close,
  busy,
  children,
}: {
  title: string
  icon: ReactNode
  close: () => void
  busy: boolean
  children: ReactNode
}) {
  const ref = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    const dialog = ref.current!
    dialog.showModal()
    return () => dialog.close()
  }, [])
  return (
    <dialog
      ref={ref}
      aria-labelledby="dialog-heading"
      onCancel={(event) => {
        event.preventDefault()
        if (!busy) close()
      }}
    >
      <header>
        <h2 id="dialog-heading">
          {icon}
          {title}
        </h2>
        <button className="icon" type="button" onClick={close} disabled={busy} aria-label="关闭">
          <X size={19} />
        </button>
      </header>
      {children}
    </dialog>
  )
}

export function CreateDialog({ close, refresh, select }: Actions) {
  const [draft, change] = useState<Draft>({ id: '', title: '', source: '', goal: false })
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  async function submit() {
    if (busy) return
    setBusy(true)
    try {
      const id = draft.id.trim()
      await api.start({ ...draft, id, title: draft.title.trim() })
      select(id)
      refresh()
      close()
    } catch (e) {
      setError(message(e))
      setBusy(false)
    }
  }
  return (
    <Dialog title="新建作业" icon={<FilePlus2 />} busy={busy} close={close}>
      <form
        onSubmit={(e) => {
          e.preventDefault()
          void submit()
        }}
      >
        <div className="dialog-content">
          <label>
            作业 ID
            <input
              required
              maxLength={100}
              value={draft.id}
              placeholder="例如 lab-03"
              onChange={(e) => change({ ...draft, id: e.target.value })}
            />
          </label>
          <label>
            标题
            <input
              value={draft.title}
              placeholder="留空时取正文首行"
              onChange={(e) => change({ ...draft, title: e.target.value })}
            />
          </label>
          <label>
            作业要求
            <textarea
              required
              rows={7}
              value={draft.source}
              placeholder="粘贴题目或 Markdown 内容…"
              onChange={(e) => change({ ...draft, source: e.target.value })}
            />
          </label>
          <label className="toggle">
            <input
              type="checkbox"
              checked={draft.goal}
              onChange={(e) => change({ ...draft, goal: e.target.checked })}
            />
            Goal 模式，仅保留归档终检
          </label>
          <p className="hint">使用本机 MockProvider 回显输入，适合演示流程。</p>
          {error && (
            <p className="error" role="alert">
              {error}
            </p>
          )}
        </div>
        <footer>
          <button type="button" className="button" disabled={busy} onClick={close}>
            取消
          </button>
          <button className="button primary" disabled={busy || !draft.id.trim() || !draft.source.trim()}>
            {busy ? '正在提交…' : '开始运行'}
          </button>
        </footer>
      </form>
    </Dialog>
  )
}

interface ApprovalProps extends Actions {
  tickets: Approval[]
  selected: string
  choose: (id: string) => void
  resolved: (id: string) => void
  inspect: (ticket: Approval) => void
}

export function ApprovalDialog({
  tickets,
  selected,
  choose,
  close,
  refresh,
  select,
  resolved,
  inspect,
}: ApprovalProps) {
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [editing, setEditing] = useState(false)
  const ticket = tickets.find((t) => t.id === selected)
  const tool = ticket?.kind === 'tool' ? ticket.request : undefined
  const [args, setArgs] = useState(() => JSON.stringify(tool?.args ?? {}, null, 2))

  async function decide(approve: boolean) {
    if (busy || !ticket) return
    setBusy(true)
    try {
      if (approve && editing && tool) {
        const value: unknown = JSON.parse(args)
        if (!value || typeof value !== 'object' || Array.isArray(value) || Object.keys(value).length === 0)
          throw new Error('参数必须是非空 JSON 对象。')
        await api.resolve(ticket.id, { action: 'edit', args: value })
      } else {
        await api.resolve(ticket.id, { action: approve ? 'approve' : 'reject' })
      }
      resolved(ticket.id)
      select(ticket.workflow_id)
      close()
    } catch (e) {
      setError(e instanceof SyntaxError ? '请输入有效的 JSON 参数。' : message(e))
      setBusy(false)
    } finally {
      refresh()
    }
  }

  return (
    <Dialog title="审批队列" icon={<ShieldCheck />} close={close} busy={busy}>
      <div className="dialog-content">
        {tickets.length > 1 || (!ticket && tickets.length > 0) ? (
          <label>
            待审批请求
            <select value={ticket?.id ?? ''} disabled={busy} onChange={(e) => choose(e.target.value)}>
              {!ticket && (
                <option disabled value="">
                  请选择请求
                </option>
              )}
              {tickets.map((t) => (
                <option key={t.id} value={t.id}>
                  {t.workflow_id} · {t.kind === 'checkpoint' ? t.node : t.request.tool}
                </option>
              ))}
            </select>
          </label>
        ) : null}
        {!ticket ? (
          <p className="hint">该审批已失效或已由其他窗口处理。</p>
        ) : (
          <>
            <div className="ticket-title">
              <strong>{ticket.workflow_id}</strong>
              <span>
                {ticket.kind === 'checkpoint' ? `节点 · ${ticket.node}` : `工具 · ${ticket.request.tool}`}
              </span>
            </div>
            {ticket.kind === 'checkpoint' ? (
              <pre className="summary">{ticket.summary}</pre>
            ) : (
              <>
                <p className="target">{ticket.request.target}</p>
                <label className="toggle">
                  <input
                    type="checkbox"
                    checked={editing}
                    disabled={busy}
                    onChange={(e) => setEditing(e.target.checked)}
                  />
                  编辑工具参数
                </label>
                {editing ? (
                  <textarea
                    aria-label="工具参数"
                    rows={7}
                    spellCheck={false}
                    value={args}
                    disabled={busy}
                    onChange={(e) => setArgs(e.target.value)}
                  />
                ) : (
                  <pre className="summary">{JSON.stringify(ticket.request.args, null, 2)}</pre>
                )}
              </>
            )}
            <button
              type="button"
              className="text-btn"
              disabled={busy}
              onClick={() => {
                inspect(ticket)
                close()
              }}
            >
              {tool ? '打开对应作业' : '查看完整工件'}
            </button>
          </>
        )}
        {error && (
          <p className="error" role="alert">
            {error}
          </p>
        )}
      </div>
      {ticket && (
        <footer>
          <button className="button danger" disabled={busy} onClick={() => void decide(false)}>
            <Pause size={15} />
            {tool ? '拒绝执行' : '拒绝并暂停'}
          </button>
          <button className="button primary" disabled={busy} onClick={() => void decide(true)}>
            <Check size={16} />
            {editing ? '按修改批准' : '批准'}
          </button>
        </footer>
      )}
    </Dialog>
  )
}
