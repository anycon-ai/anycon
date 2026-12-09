import {
  expect,
  test,
  type Browser,
  type BrowserContext,
  type Page,
  type WebSocket,
} from '@playwright/test'

import { CLOSE_CODE, DIRECT_PATH, DIRECT_PORTS } from '../../packages/protocol/src/constants.js'
import { daemonDevices, runCli } from '../helpers/cli.js'
import { exactText } from '../helpers/i18n.js'
import { readState } from '../helpers/state.js'
import {
  CONNECT_TIMEOUT,
  TURN_TIMEOUT,
  expectNodeOnline,
  openDevicesTab,
  pairNewBrowser,
} from '../helpers/ui.js'

const directTitle = exactText('direct.title')
const sessionPath = /\/s\/(sess_[0-9A-Za-z]+)$/

function observeSockets(sockets: WebSocket[]) {
  return async (context: BrowserContext): Promise<void> => {
    context.on('page', (page) => page.on('websocket', (socket) => sockets.push(socket)))
    // Playwright 的 WebSocket close 事件没有关闭码，从真实浏览器的 CloseEvent 读取。
    await context.addInitScript(() => {
      const closeCodes: Record<string, number> = {}
      Object.assign(window, { e2eSocketCloseCodes: closeCodes })
      globalThis.WebSocket = class extends WebSocket {
        constructor(url: string | URL, protocols?: string | string[]) {
          super(url, protocols)
          this.addEventListener('close', ({ code }) => {
            closeCodes[this.url] = code
          })
        }
      }
    })
  }
}

function closeCode(page: Page, socket: WebSocket): Promise<number | undefined> {
  return page.evaluate((url) => {
    const observed = window as Window & { e2eSocketCloseCodes?: Record<string, number> }
    return observed.e2eSocketCloseCodes?.[url]
  }, socket.url())
}

function isDirectSocket(socket: WebSocket): boolean {
  const url = new URL(socket.url())
  const [firstPort, lastPort] = DIRECT_PORTS
  return (
    url.protocol === 'ws:' &&
    url.hostname === '127.0.0.1' &&
    url.pathname === DIRECT_PATH &&
    Number(url.port) >= firstPort &&
    Number(url.port) <= lastPort
  )
}

function activeSockets(sockets: WebSocket[], matches: (socket: WebSocket) => boolean): WebSocket[] {
  return sockets.filter((socket) => matches(socket) && !socket.isClosed())
}

async function waitForSocket(
  sockets: WebSocket[],
  matches: (socket: WebSocket) => boolean,
  label: string,
): Promise<WebSocket> {
  const active = () => activeSockets(sockets, matches)
  await expect.poll(() => active().map((socket) => socket.url()), label).toHaveLength(1)
  const [socket] = active()
  if (!socket) throw new Error(`${label}: WebSocket closed before it could be checked`)
  return socket
}

function directRecords(page: Page): Promise<unknown[]> {
  return page.evaluate(async () => {
    const db = await new Promise<IDBDatabase>((resolve, reject) => {
      const request = indexedDB.open('anycon')
      request.onsuccess = () => resolve(request.result)
      request.onerror = () => reject(request.error)
    })
    try {
      return await new Promise<unknown[]>((resolve, reject) => {
        const request = db.transaction('direct', 'readonly').objectStore('direct').getAll()
        request.onsuccess = () => resolve(request.result)
        request.onerror = () => reject(request.error)
      })
    } finally {
      db.close()
    }
  })
}

async function enableDirect(page: Page): Promise<void> {
  const settings = page.getByRole('region', { name: directTitle })
  const error = settings.getByRole('alert')
  const toast = page.getByTestId('toaster').getByText(exactText('direct.switched'))
  await settings.getByRole('button', { name: directTitle }).click({ timeout: CONNECT_TIMEOUT })
  await expect(toast.or(error)).toBeVisible({ timeout: 70_000 })
  if (await error.isVisible()) {
    // 端口全被占用时，报告节点返回的 18900–18909 错误。
    throw new Error(`Could not enable local direct connection: ${await error.innerText()}`)
  }
  await expect(toast).toBeVisible()
  await expect(settings.getByRole('switch', { name: directTitle })).toBeChecked()
  await expect(settings.getByText(exactText('direct.using'))).toBeVisible()
}

async function sendAndExpectReply(page: Page, socket: WebSocket, message: string): Promise<void> {
  let sent = 0
  let received = 0
  const onSent = () => {
    sent++
  }
  const onReceived = () => {
    received++
  }
  await expect(page.getByTestId('composer-input')).toBeEditable({ timeout: CONNECT_TIMEOUT })
  await page.getByTestId('composer-input').fill(message)
  socket.on('framesent', onSent)
  socket.on('framereceived', onReceived)
  try {
    await page.getByTestId('composer-send').click()
    await expect(page).toHaveURL(sessionPath, { timeout: CONNECT_TIMEOUT })
    await expect(page.getByTestId('message-assistant').last()).toContainText(
      `You said: ${message}`,
      {
        timeout: TURN_TIMEOUT,
      },
    )
    expect(sent, `Frames sent on ${socket.url()}`).toBeGreaterThan(0)
    expect(received, `Frames received on ${socket.url()}`).toBeGreaterThan(0)
  } finally {
    socket.off('framesent', onSent)
    socket.off('framereceived', onReceived)
  }
}

test.beforeEach(() => {
  const state = readState()
  test.skip(!state.daemonStarted, 'needs the shared e2e daemon')
  test.skip(state.webMode === 'preview', 'Vite preview has a different origin from daemon hub.url')
  test.skip(
    new URL(state.webUrl).origin !== new URL(state.hubUrl).origin,
    'local direct connections require the page origin to match daemon hub.url',
  )
})

test('local direct connection survives reload, falls back to the hub and closes for all browsers', async ({
  browser,
}) => {
  const state = readState()
  test.setTimeout(240_000)

  const hubSocketUrl = `${state.hubUrl.replace(/^http/, 'ws')}/v1/ws`
  const isHubSocket = (socket: WebSocket) => socket.url() === hubSocketUrl
  const deviceNames = ['e2e-direct-primary', 'e2e-direct-secondary'] as const
  const contexts: BrowserContext[] = []
  const sockets: WebSocket[] = []
  let peerBrowser: Browser | undefined
  let sessionId: string | undefined

  try {
    const primary = await pairNewBrowser(browser, state, {
      deviceName: deviceNames[0],
      prepare: observeSockets(sockets),
    })
    contexts.push(primary.context)
    const { page } = primary
    const nodePath = new URL(page.url()).pathname
    const indicator = 'direct-indicator'

    // 导航销毁旧文档时，Chromium 不一定向 Playwright 报告旧 WebSocket 已关闭。
    sockets.length = 0
    await openDevicesTab(page)
    const initialHub = await waitForSocket(sockets, isHubSocket, 'Hub relay before enabling direct')
    await enableDirect(page)
    const direct = await waitForSocket(
      sockets,
      isDirectSocket,
      'Loopback WebSocket for the paired node',
    )
    const port = Number(new URL(direct.url()).port)
    await expect
      .poll(() => closeCode(page, initialHub), 'Hub closes normally once the node is direct')
      .toBe(1000)
    await expect
      .poll(() => directRecords(page))
      .toEqual([expect.objectContaining({ port, enabled_at_ms: expect.any(Number) })])

    await page.getByTestId('node-switcher').click()
    await page.getByTestId('node-list').click()
    await expect(page).toHaveURL(/\/nodes$/)
    const row = page.getByTestId('nodes-row')
    await expect(row.getByTestId(indicator)).toBeVisible()
    await row.getByTestId('nodes-home').click()
    const headerIndicator = page.getByTestId('node-status').getByTestId(indicator)
    await expect(page).toHaveURL((url) => url.pathname === nodePath)
    await expect(headerIndicator).toBeVisible()

    await page.getByTestId('node-new-scratch').click()
    try {
      await sendAndExpectReply(page, direct, 'hello over loopback')
    } finally {
      sessionId = sessionPath.exec(new URL(page.url()).pathname)?.[1]
    }
    expect(sockets.filter(isHubSocket)).toEqual([initialHub])
    const crumb = page.getByRole('navigation', { name: exactText('common.breadcrumb') })
    await expect(crumb.getByTestId(indicator)).toBeVisible()
    const sessionUrl = new URL(page.url()).pathname

    sockets.length = 0
    await page.reload()
    await expect(crumb.getByTestId(indicator)).toBeVisible({ timeout: CONNECT_TIMEOUT })
    const reloaded = await waitForSocket(
      sockets,
      isDirectSocket,
      'New loopback WebSocket after reload',
    )
    expect(reloaded.url()).toBe(direct.url())
    expect(sockets.filter(isHubSocket)).toHaveLength(0)

    await crumb.getByRole('link', { name: 'e2e-node' }).click()
    await page.getByTestId('node-settings-link').click()
    await page.getByTestId('tab-devices').click()
    await page.getByRole('switch', { name: directTitle }).click()
    await page.getByRole('button', { name: exactText('direct.closeBrowser') }).click()
    await expect
      .poll(() => reloaded.isClosed(), 'Browser-only disable closes the loopback WebSocket')
      .toBe(true)
    await expect
      .poll(() => directRecords(page))
      .toEqual([expect.objectContaining({ port, disabled: true })])
    await expect(page.getByText(exactText('direct.enabledOnNode'))).toBeVisible()
    await expectNodeOnline(page)
    const relay = await waitForSocket(sockets, isHubSocket, 'Hub relay after browser-only disable')
    await page.getByTestId('sidebar').locator(`a[href="${sessionUrl}"]`).first().click()
    await expect(page).toHaveURL((url) => url.pathname === sessionUrl)
    await expect(page.getByTestId(indicator)).toHaveCount(0)
    await sendAndExpectReply(page, relay, 'hello over the hub again')
    expect(activeSockets(sockets, isDirectSocket)).toHaveLength(0)

    const peerSockets: WebSocket[] = []
    peerBrowser = await browser.browserType().launch()
    const peer = await pairNewBrowser(peerBrowser, state, {
      deviceName: deviceNames[1],
      prepare: observeSockets(peerSockets),
    })
    contexts.push(peer.context)
    peerSockets.length = 0
    await openDevicesTab(peer.page)
    await enableDirect(peer.page)
    const peerDirect = await waitForSocket(
      peerSockets,
      isDirectSocket,
      'Second browser using the same listener',
    )
    await crumb.getByRole('link', { name: 'e2e-node' }).click()
    await page.getByTestId('node-settings-link').click()
    await page.getByTestId('tab-devices').click()
    await enableDirect(page)
    const primaryDirect = await waitForSocket(
      sockets,
      isDirectSocket,
      'First browser using direct again',
    )
    expect(peerDirect.url()).toBe(primaryDirect.url())

    await page.getByRole('switch', { name: directTitle }).click()
    await page.getByRole('button', { name: exactText('direct.closeNode') }).click()
    for (const [client, socket] of [
      [page, primaryDirect],
      [peer.page, peerDirect],
    ] as const) {
      await expect
        .poll(() => closeCode(client, socket), 'Node disable closes the direct socket with 4010')
        .toBe(CLOSE_CODE.DIRECT_DISABLED)
      await expect.poll(() => directRecords(client)).toEqual([])
      await expect(client.getByRole('button', { name: directTitle })).toBeEnabled({
        timeout: CONNECT_TIMEOUT,
      })
      await expect(client.getByText(exactText('direct.enabledOnNode'))).toHaveCount(0)
      await expect(client.getByTestId(indicator)).toHaveCount(0)
    }
    await waitForSocket(sockets, isHubSocket, 'First browser falls back to hub after node disable')
    await waitForSocket(
      peerSockets,
      isHubSocket,
      'Second browser falls back to hub after node disable',
    )
    await expect
      .poll(async () => (await runCli(state, ['config', 'get', 'direct.enabled'])).trim())
      .toBe('false')
  } finally {
    await Promise.all(contexts.map((context) => context.close().catch(() => undefined)))
    await peerBrowser?.close().catch(() => undefined)
    await runCli(state, ['config', 'set', 'direct.enabled', 'false']).catch(() => undefined)
    if (sessionId) await runCli(state, ['delete', sessionId, '--yes']).catch(() => undefined)
    for (const device of await daemonDevices(state).catch(() => [])) {
      if (deviceNames.some((name) => name === device.name)) {
        await runCli(state, ['revoke', device.device_id]).catch(() => undefined)
      }
    }
  }
})
