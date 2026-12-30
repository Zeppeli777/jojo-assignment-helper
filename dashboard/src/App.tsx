import { useState } from 'react'
import {
  Activity,
  ArrowRight,
  BookOpen,
  Check,
  ChevronRight,
  CircleAlert,
  Clock3,
  Files,
  Inbox,
  Layers3,
  ListChecks,
  Minus,
  Play,
  Plus,
  RefreshCw,
  Search,
  ShieldCheck,
  X,
} from 'lucide-react'
import { api, message, phases, type Approval, type Assignment, type Workflow } from './api'
import { ApprovalDialog, CreateDialog } from './Dialogs'
import Reader from './Reader'
import { description, useWorkspace, type Activity as Event } from './useWorkspace'

function status(item: Assignment, pending: boolean) {
  if (pending) return '待审批'
  if (item.paused) return '已暂停'
  if (item.running) return '运行中'
  if (!item.phase) return '不可读'
  return item.phase === 'archived' ? phases.archived : '待继续'
}

function AssignmentList({
  items,
  current,
  select,
  pending,
}: {
  items: Assignment[]
  current: string
  select: (id: string) => void
  pending: Set<string>
}) {
  const [query, setQuery] = useState('')
  const search = query.trim().toLocaleLowerCase()
  const visible = items.filter((item) => (item.id + ' ' + item.title).toLocaleLowerCase().includes(search))
  return (
    <nav className="sidebar" aria-label="作业列表">
      <div className="section-heading">
        <Layers3 size={18} />
        <h2>我的作业</h2>
        <span className="count">{items.length}</span>
      </div>
      <div className="search">
        <Search size={16} />
        <input
          type="search"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          aria-label="搜索作业"
          placeholder="搜索名称或 ID"
        />
      </div>
      <div className="assignments">
        {!visible.length && <p className="hint">{search ? '没有匹配的作业' : '还没有作业'}</p>}
        {visible.map((a) => {
          const label = status(a, pending.has(a.id))
          return (
            <button
              key={a.id}
              className="assignment"
              aria-current={current === a.id}
              onClick={() => select(a.id)}
            >
              <strong title={a.title}>{a.title}</strong>
              <span>
                <small>{a.id}</small>
                <small className="state" data-state={label}>
                  {label}
                </small>
              </span>
            </button>
          )
        })}
      </div>
      <div className="side-note">
        <BookOpen size={16} />
        本机工作区<span>Mock</span>
      </div>
    </nav>
  )
}

function Progress({
  item,
  ticket,
  open,
  resume,
  busy,
}: {
  item: Workflow
  ticket?: Approval
  open: (id: string) => void
  resume: () => void
  busy: boolean
}) {
  const { meta, nodes } = item
  const label = status({ ...meta, running: item.running }, !!ticket)
  return (
    <section className="card progress" aria-label="流水线进度">
      <div className="title-row">
        <div>
          <div className="meta">
            <span>{meta.id}</span>
            <i />
            修订 {meta.revision} 次
            <span className="state" data-state={label}>
              {label}
            </span>
          </div>
          <h1>{meta.title || meta.id}</h1>
        </div>
        {ticket ? (
          <button className="button gold" onClick={() => open(ticket.id)}>
            <ShieldCheck size={17} />
            查看审批
            <ChevronRight size={15} />
          </button>
        ) : (
          !item.running &&
          meta.phase !== 'archived' &&
          !item.definition_error && (
            <button className="button primary" disabled={busy} onClick={resume}>
              <Play size={15} />
              {busy ? '启动中…' : '恢复作业'}
            </button>
          )
        )}
      </div>
      {nodes.length > 0 && (
        <ol className="steps">
          {nodes.map((node, i) => (
            <li key={node.id} data-status={node.status} title={node.id}>
              <span className="step-dot">
                {node.status === 'completed' ? (
                  <Check />
                ) : node.status === 'awaiting_approval' ? (
                  <Clock3 />
                ) : node.status === 'skipped' ? (
                  <Minus />
                ) : (
                  i + 1
                )}
              </span>
              <span>{phases[node.phase]}</span>
              <small>
                {
                  {
                    completed: '已完成',
                    awaiting_approval: ticket ? '待审批' : '已暂停',
                    current: item.running ? '进行中' : '待继续',
                    pending: '未开始',
                    skipped: '已跳过',
                  }[node.status]
                }
              </small>
            </li>
          ))}
        </ol>
      )}
      {item.definition_error && <p className="error">{item.definition_error}</p>}
    </section>
  )
}

function Timeline({ events, current, connected }: { events: Event[]; current: string; connected: boolean }) {
  const activity = events.filter((e) => e.workflow_id === current || !e.workflow_id)
  return (
    <aside className="card timeline" aria-label="实时事件流">
      <div className="section-heading">
        <Activity size={19} />
        <h2>实时动态</h2>
        <span className={'live' + (connected ? '' : ' offline')}>{connected ? 'LIVE' : '离线'}</span>
      </div>
      {activity.length ? (
        <ol aria-live="polite" aria-relevant="additions">
          {activity.map((e, i) => (
            <li key={`${e.timestamp}-${e.type}-${activity.length - i}`} data-type={e.type}>
              <span>{description(e)}</span>
              <time dateTime={new Date(e.timestamp).toISOString()}>
                {new Date(e.timestamp).toLocaleTimeString('zh-CN', { hour12: false })}
              </time>
            </li>
          ))}
        </ol>
      ) : (
        <div className="quiet">
          <Clock3 size={27} />
          <strong>{connected ? '暂无实时事件' : '正在恢复连接'}</strong>
          <p>
            {connected ? '本次连接后的节点与审批动态会显示在这里。' : '断线期间会定时刷新作业和审批队列。'}
          </p>
        </div>
      )}
    </aside>
  )
}

function Empty({ create }: { create: () => void }) {
  return (
    <section className="card empty">
      <div className="empty-art" aria-hidden="true">
        <span />
        <span />
        <span>
          <ListChecks size={44} strokeWidth={1.5} />
        </span>
        <b>✦</b>
        <b>✦</b>
      </div>
      <h1>新建第一份作业</h1>
      <p>
        输入作业要求，查看规划、解答和审核进度。
        <br />
        本机 Mock 模式可离线体验审批与导出。
      </p>
      <button className="button primary" onClick={create}>
        填写作业要求
        <ArrowRight size={16} />
      </button>
    </section>
  )
}

export default function App() {
  const { connected, events, current, select, items, approvals, detail, error, refresh, resolved } =
    useWorkspace()
  const [modal, setModal] = useState<'create' | { ticket: string }>()
  const [inspecting, inspect] = useState<Approval>()
  const [resuming, setResuming] = useState(false)
  const [notice, setNotice] = useState('')
  const ticket = approvals.find((t) => t.workflow_id === current)
  const next = ticket ?? approvals[0]
  const open = (id: string) => setModal({ ticket: id })
  const create = () => setModal('create')
  const selectItem = (id: string) => {
    select(id)
    setNotice('')
    inspect(undefined)
  }
  const actions = { select: selectItem, refresh, close: () => setModal(undefined) }
  async function resume() {
    setResuming(true)
    setNotice('')
    try {
      await api.resume(current)
    } catch (e) {
      setNotice(message(e))
    } finally {
      setResuming(false)
      refresh()
    }
  }

  return (
    <>
      <header className="bar">
        <div className="brand">
          <img src="/mark.svg" alt="" width="38" height="38" />
          <strong>JoJo</strong>
          <span>作业助手</span>
        </div>
        <div className="actions">
          <span className={connected ? 'connection' : 'connection offline'}>
            {connected ? '实时连接' : '正在重连'}
          </span>
          <button className="icon" aria-label="刷新工作区" title="刷新工作区" onClick={refresh}>
            <RefreshCw size={16} />
          </button>
          <button
            className="button"
            aria-label={`审批队列，待审批 ${approvals.length} 项`}
            onClick={() => next && open(next.id)}
            disabled={!next}
          >
            <Inbox size={17} />
            <span>待审批</span>
            <b>{approvals.length}</b>
          </button>
          <button className="button primary" onClick={create}>
            <Plus size={17} />
            新建作业
          </button>
        </div>
      </header>
      <div className="shell">
        <AssignmentList
          items={items ?? []}
          current={current}
          select={selectItem}
          pending={new Set(approvals.map((a) => a.workflow_id))}
        />
        <main>
          <div className="compact-switch">
            <label>
              <Files size={16} />
              我的作业
              <select aria-label="切换作业" value={current} onChange={(e) => selectItem(e.target.value)}>
                {!items?.length && <option value="">暂无作业</option>}
                {items?.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.title} · {a.id}
                  </option>
                ))}
              </select>
            </label>
          </div>
          {(notice || error) && (
            <div className="warning" role="alert">
              <CircleAlert size={17} />
              <span>{notice || error}</span>
              {notice ? (
                <button className="icon" aria-label="关闭提示" onClick={() => setNotice('')}>
                  <X size={16} />
                </button>
              ) : (
                <button className="text-btn" onClick={refresh}>
                  重试
                </button>
              )}
            </div>
          )}
          {detail ? (
            <>
              <Progress
                item={detail}
                ticket={ticket}
                open={open}
                resume={() => void resume()}
                busy={resuming}
              />
              <div className="workspace">
                <Reader
                  item={detail}
                  key={inspecting?.id ?? detail.meta.id}
                  initial={inspecting?.kind === 'checkpoint' ? inspecting.output : undefined}
                />
                <Timeline current={current} events={events} connected={connected} />
              </div>
            </>
          ) : (
            !error &&
            (items?.length === 0 ? <Empty create={create} /> : <p className="hint">正在载入作业…</p>)
          )}
        </main>
      </div>
      {modal === 'create' ? (
        <CreateDialog {...actions} />
      ) : (
        modal && (
          <ApprovalDialog
            {...actions}
            tickets={approvals}
            selected={modal.ticket}
            choose={open}
            key={modal.ticket}
            resolved={resolved}
            inspect={(t) => {
              selectItem(t.workflow_id)
              inspect(t)
            }}
          />
        )
      )}
    </>
  )
}
