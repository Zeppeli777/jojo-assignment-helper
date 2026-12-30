// 本机真实 jojo 二进制和 Vite 生产预览，独立临时工作区，无头浏览器只访问回环地址。
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { basename, dirname, resolve } from 'node:path'
import { test } from 'node:test'
import { chromium } from 'playwright'
import { preview } from 'vite'

test('新建、拒绝、恢复、修订、审批、差异、下载与断线恢复', { timeout: 120000 }, async () => {
  const workspace = await mkdtemp(resolve(tmpdir(), 'jojo-dashboard-'))
  const executable =
    process.env.JOJO_TEST_BIN ||
    resolve('../target/debug', process.platform === 'win32' ? 'jojo.exe' : 'jojo')
  const service = spawn(executable, ['serve', '--bind', '127.0.0.1:0'], {
    cwd: workspace,
    windowsHide: true,
    stdio: ['ignore', 'pipe', 'ignore'],
    env: {
      ...process.env,
      HOME: workspace,
      USERPROFILE: workspace,
      JOJO_PROVIDER: 'mock',
      JOJO_CONFIG: resolve(workspace, 'jojo.toml'),
      JOJO_VAULT_PATH: resolve(workspace, 'vault.enc'),
    },
  })
  let vite, browser
  try {
    const [line] = await Promise.race([
      once(service.stdout, 'data', { signal: AbortSignal.timeout(15000) }),
      once(service, 'exit').then(() => {
        throw new Error('jojo serve 提前退出')
      }),
    ])
    const port = String(line).match(/127\.0\.0\.1:(\d+)/)?.[1]
    assert.ok(port)
    process.env.JOJO_SERVER_PORT = port
    vite = await preview({ preview: { host: '127.0.0.1', port: 0 }, logLevel: 'error' })
    browser = await chromium.launch({
      headless: true,
      args: ['--disable-background-networking', '--disable-sync'],
    })
    const page = await browser.newPage({ viewport: { width: 1350, height: 840 }, locale: 'zh-CN' })
    page.setDefaultTimeout(9000)
    const errors = []
    const external = []
    page.on('pageerror', (e) => errors.push(e.message))
    await page.route('**/*', (route) => {
      const url = new URL(route.request().url())
      if (url.hostname === '127.0.0.1') return route.continue()
      external.push(url.hostname)
      return route.abort()
    })
    const shot = async (name) => {
      if (process.env.JOJO_QA_SHOTS) {
        await page.screenshot({ path: resolve(process.env.JOJO_QA_SHOTS, name + '.png'), fullPage: true })
      }
    }
    const button = (name) => page.getByRole('button', { name, exact: true })
    const visible = (locator) => locator.first().waitFor({ state: 'visible' })
    const noOverflow = async () =>
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), true)

    const url = `http://127.0.0.1:${vite.httpServer.address().port}`
    const connections = []
    page.on('websocket', (socket) => connections.push(socket))
    // 只捕获真实连接供测试主动断开，重连和补拉仍由应用处理。
    await page.addInitScript(() => {
      window.WebSocket = class extends window.WebSocket {
        constructor(...args) {
          super(...args)
          if (this.url.endsWith('/ws/events')) window.live = this
        }
      }
    })
    await page.goto(url)
    await visible(page.getByText('实时连接'))
    await visible(button('填写作业要求'))
    await shot('empty')
    await button('新建作业').click()
    const form = page.getByRole('dialog')
    const input = form.getByLabel('作业 ID')
    await input.fill('../invalid')
    await form.getByLabel('标题').fill('采样频率与混叠实验')
    await form
      .getByLabel('作业要求')
      .fill(
        [
          '# 信号分析',
          '',
          '观察 **采样频率** 对频谱的影响。',
          '',
          '| 采样率 | 频率 |',
          '| --- | --- |',
          '| 8 kHz | 1 kHz |',
          '',
          '<img src="https://blocked.invalid/example" onerror="window.untrusted = true">',
          '![外部图片](https://blocked.invalid/sample)',
          '',
          'VERDICT: REVISE: 补充一次定量分析',
        ].join('\n'),
      )
    await button('开始运行').click()
    await visible(form.getByRole('alert'))
    await input.fill('lab-03')
    await button('开始运行').click()
    await visible(button('查看审批'))
    await visible(page.locator('.timeline').getByText('等待节点审批'))
    await shot('pending')
    const tickets = async () => (await page.request.get(url + '/api/approvals')).json()
    const before = await tickets()
    const seenSockets = connections.length
    await page.evaluate(() => window.live.close())
    await visible(page.getByText('正在重连'))
    await visible(page.getByText('实时连接'))
    assert.ok(connections.length > seenSockets)
    assert.deepEqual(await tickets(), before)

    // 弹窗按一次性票据绑定，旧请求关闭后再处理下一个。
    const review = async (node, action, capture) => {
      await button('查看审批').click()
      await visible(form.getByText(`节点 · ${node}`))
      if (capture) await shot(capture)
      await button(action).click()
      await form.waitFor({ state: 'hidden' })
    }
    await review('plan', '拒绝并暂停', 'approval')
    await visible(button('恢复作业'))
    await button('恢复作业').click()
    await review('plan', '批准')
    await button('查看审批').click()
    await button('查看完整工件').click()
    assert.equal(await page.getByLabel('选择工件').inputValue(), '03-review.md')
    await review('review', '批准')
    await review('review', '批准')
    await visible(page.locator('.progress .state').getByText('已归档'))
    await visible(page.locator('.timeline').getByText('作业已归档'))
    assert.doesNotMatch(await page.locator('.timeline').innerText(), /遗漏了部分事件/)
    await visible(page.locator('article table'))
    assert.equal(await page.locator('article img').count(), 0)
    assert.equal(await page.evaluate(() => window.untrusted), undefined)
    assert.equal(await page.getByLabel('选择工件').inputValue(), '02-report.v2.md')
    await shot('archived')
    await button('原文').click()
    await visible(page.locator('.raw'))
    assert.match(await page.locator('.raw').textContent(), /\*\*采样频率\*\*/)
    await button('版本差异').click()
    await visible(page.locator('.diff .insert'))
    await page.getByLabel('仅看改动').check()
    assert.equal(await page.locator('.diff .equal').count(), 0)
    await shot('diff')
    await page.getByLabel('对比起始版本').selectOption('2')
    await visible(page.locator('.diff .delete'))
    assert.equal(await page.getByLabel('对比目标版本').inputValue(), '1')
    await page.getByLabel('选择工件').selectOption('02-report.md')
    const download = page.waitForEvent('download')
    await page.getByRole('link', { name: '导出 Word' }).click()
    const file = await download
    assert.equal(file.suggestedFilename(), '02-report.docx')
    const bytes = await readFile(await file.path())
    assert.equal(bytes.subarray(0, 2).toString(), 'PK')

    // 另一个客户端新增作业，验证列表实时联动、搜索和长标题布局。
    const longTitle = '离散时间信号的采样与重建实验'.repeat(4)
    const other = await page.request.post(url + '/api/workflows', {
      data: { id: 'lab-04', title: longTitle, source: '小组实验', goal: true },
    })
    assert.equal(other.status(), 202)
    const search = page.getByLabel('搜索作业')
    await search.fill('lab-04')
    await page.locator('.assignment').filter({ hasText: 'lab-04' }).click()
    assert.equal(await page.locator('.assignment').count(), 1)
    await visible(page.getByRole('heading', { name: longTitle }))
    await visible(button('查看审批'))
    await search.fill('')
    await noOverflow()
    await page.setViewportSize({ width: 390, height: 844 })
    await noOverflow()
    await review('review', '拒绝并暂停', 'compact-approval')
    await visible(button('恢复作业'))
    await page.getByLabel('切换作业').selectOption('lab-03')
    await visible(page.getByRole('heading', { name: '采样频率与混叠实验' }))
    await page.setViewportSize({ width: 1350, height: 840 })

    const firstCount = connections.length
    await page.reload()
    await visible(page.getByText('实时连接'))
    await visible(page.locator('.progress .state').getByText('已归档'))
    assert.ok(connections.length > firstCount)
    for (const [width, height] of [
      [1024, 690],
      [760, 480],
      [390, 844],
      [320, 720],
    ]) {
      await page.setViewportSize({ width, height })
      await noOverflow()
      if (width === 390 || width === 760) await shot(`compact-${width}`)
    }
    assert.deepEqual(external, [])
    assert.deepEqual(errors, [])
  } finally {
    await browser?.close()
    await vite?.close()
    if (service.pid && service.exitCode === null) {
      const ended = once(service, 'exit')
      service.kill()
      await ended
    }
    assert.equal(dirname(workspace), resolve(tmpdir()))
    assert.ok(basename(workspace).startsWith('jojo-dashboard-'))
    await rm(workspace, { recursive: true, force: true, maxRetries: 4 })
  }
})
