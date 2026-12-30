import { useEffect, useMemo, useState } from 'react'
import { ArrowRight, ChevronDown, Download, FileText } from 'lucide-react'
import MarkdownIt from 'markdown-it'
import { api, message, type Diff, type Workflow } from './api'

const markdown = new MarkdownIt({ html: false, linkify: false, breaks: true })
// 工件可能来自不可信模型。仅保留链接文字和图片说明，预览不自动发出任何外部请求。
markdown.renderer.rules.image = (tokens, i) => markdown.utils.escapeHtml(tokens[i]?.content ?? '')
markdown.renderer.rules.link_open = () => '<span class="reference">'
markdown.renderer.rules.link_close = () => '</span>'

type Mode = 'preview' | 'raw' | 'diff'

export default function Reader({ item, initial }: { item: Workflow; initial?: string }) {
  const { meta, artifacts } = item
  const [choice, setChoice] = useState(() => artifacts.filter((a) => a.name === initial).at(-1)?.file_name)
  const [mode, setMode] = useState<Mode>('preview')
  const [pair, setPair] = useState<[number, number]>()
  const [changesOnly, setChangesOnly] = useState(false)
  const [loaded, setLoaded] = useState<{ key: string; value?: string | Diff; error?: string }>()
  const latest = (name: string) => artifacts.filter((a) => a.name === name).at(-1)
  const file =
    choice === ''
      ? undefined
      : (artifacts.find((a) => a.file_name === choice) ??
        latest('report') ??
        (meta.checkpoint && latest(meta.checkpoint.artifact.name)) ??
        artifacts.at(-1))
  const versions = artifacts.filter((a) => a.name === file?.name)
  const index = Math.max(
    1,
    versions.findIndex((a) => a.file_name === file?.file_name),
  )
  const [from, to] = pair ?? [versions[index - 1]?.version ?? 1, versions[index]?.version ?? 2]
  const diffable = versions.length > 1
  const isMarkdown = !file || /^(md|markdown)$/i.test(file.ext)
  const active = mode === 'diff' && diffable ? 'diff' : mode === 'preview' && isMarkdown ? 'preview' : 'raw'
  const filename = file?.file_name
  const name = file?.name
  const diffing = active === 'diff'
  const key = JSON.stringify([meta.id, filename, meta.updated_ms, diffing, from, to])

  useEffect(() => {
    if (!filename || !name) return
    const request = new AbortController()
    const read = diffing
      ? api.diff(meta.id, name, from, to, request.signal)
      : api.text(meta.id, filename, request.signal)
    read
      .then((value) => {
        if (!request.signal.aborted) setLoaded({ key, value })
      })
      .catch((e) => {
        if (!request.signal.aborted) setLoaded({ key, error: message(e) })
      })
    return () => request.abort()
  }, [meta.id, filename, name, key, diffing, from, to])

  const data = !file ? { value: meta.source, error: undefined } : loaded?.key === key ? loaded : undefined
  const source = data?.value
  const html = useMemo(
    () => (active === 'preview' && typeof source === 'string' ? markdown.render(source) : ''),
    [active, source],
  )

  const tabs: [Mode, string][] = [
    ['preview', '预览'],
    ['raw', '原文'],
    ['diff', '版本差异'],
  ]
  return (
    <section className="reader card" aria-label="工件阅读器">
      <div className="reader-head">
        <div className="section-heading">
          <FileText size={18} />
          <h2>工件</h2>
          <span className="count">{artifacts.length}</span>
        </div>
        <label className="choose-file">
          <select
            aria-label="选择工件"
            value={filename ?? ''}
            onChange={(e) => {
              setChoice(e.target.value)
              setMode('preview')
              setPair(undefined)
              setChangesOnly(false)
            }}
          >
            <option value="">原始要求</option>
            {artifacts.map((a) => (
              <option key={a.file_name} value={a.file_name}>
                {a.file_name}
              </option>
            ))}
          </select>
          <ChevronDown size={15} />
        </label>
        {file && isMarkdown && !diffing && typeof source === 'string' && source.trim() && (
          <a
            className="button subtle download"
            href={api.docx(meta.id, file.file_name)}
            download
            aria-label="导出 Word"
            title="导出当前版本为 Word"
          >
            <Download size={16} />
            <span>导出 Word</span>
          </a>
        )}
      </div>
      <div className="tabs" role="group" aria-label="阅读方式">
        {tabs.map(([id, label]) => (
          <button
            key={id}
            aria-pressed={active === id}
            disabled={(id === 'preview' && !isMarkdown) || (id === 'diff' && !diffable)}
            title={id === 'diff' && !diffable ? '工件至少需要两个版本' : undefined}
            onClick={() => setMode(id)}
          >
            {label}
          </button>
        ))}
      </div>
      {diffing && (
        <div className="diff-controls">
          {([from, to] as const).map((v, i) => (
            <label key={i}>
              {i === 1 && <ArrowRight size={15} />}
              <select
                aria-label={i === 0 ? '对比起始版本' : '对比目标版本'}
                value={v}
                onChange={(e) => {
                  const next = Number(e.target.value)
                  if (next === (i === 0 ? to : from)) setPair([to, from])
                  else setPair(i === 0 ? [next, to] : [from, next])
                }}
              >
                {versions.map((a) => (
                  <option key={a.version} value={a.version}>
                    v{a.version}
                  </option>
                ))}
              </select>
            </label>
          ))}
          {source && typeof source === 'object' && (
            <div className="diff-counts">
              <b>+{source.added}</b> <b>−{source.removed}</b>
            </div>
          )}
          <label className="toggle">
            <input type="checkbox" checked={changesOnly} onChange={(e) => setChangesOnly(e.target.checked)} />
            仅看改动
          </label>
        </div>
      )}
      <div className="document" key={key + active} tabIndex={0} aria-label="工件内容">
        {!data ? (
          <p className="hint">正在读取…</p>
        ) : data.error ? (
          <p className="error" role="alert">
            {data.error}
          </p>
        ) : typeof source === 'object' ? (
          <LineDiff diff={source} changesOnly={changesOnly} />
        ) : !source ? (
          <p className="hint">工件为空</p>
        ) : active === 'preview' ? (
          <article className="markdown" dangerouslySetInnerHTML={{ __html: html }} />
        ) : (
          <pre className="raw">{source}</pre>
        )}
      </div>
    </section>
  )
}

function LineDiff({ diff, changesOnly }: { diff: Diff; changesOnly: boolean }) {
  if (diff.added === 0 && diff.removed === 0) return <p className="hint">两个版本内容相同</p>
  return (
    <div className="diff" aria-label="逐行差异">
      {diff.lines.map((line, i) =>
        changesOnly && line.kind === 'equal' ? null : (
          <div key={i} className={line.kind}>
            <span>{line.old_line}</span>
            <span>{line.new_line}</span>
            <b>{line.kind === 'insert' ? '+' : line.kind === 'delete' ? '−' : ' '}</b>
            <code>{line.text.replace(/\n$/, '') || ' '}</code>
          </div>
        ),
      )}
    </div>
  )
}
