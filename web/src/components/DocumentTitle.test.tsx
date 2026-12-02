// 标签页标题：「‹页面› – Anycon」，页面名来自路由的 staticData 或页面自己给的名字，「现在」的个数是前缀（spec/web.md § 10）。
import { Outlet, RouterProvider, createMemoryHistory, createRootRoute, createRoute, createRouter } from '@tanstack/react-router'
import { act, render } from '@testing-library/react'
import { afterEach, describe, expect, it } from 'vitest'
import { setPageTitle, setTitleCount, usePageTitle } from '@/lib/pageTitle'
import { DocumentTitle } from './DocumentTitle'

function Named({ name }: { name: string }) {
  usePageTitle(name)
  return null
}

function mount(path: string) {
  const root = createRootRoute({
    component: () => (
      <>
        <DocumentTitle />
        <Outlet />
      </>
    ),
  })
  const inbox = createRoute({ getParentRoute: () => root, path: '/inbox', staticData: { title: 'inbox.title' }, component: () => null })
  const settings = createRoute({ getParentRoute: () => root, path: '/settings', staticData: { title: 'settings.title' }, component: () => <Outlet /> })
  const appearance = createRoute({ getParentRoute: () => settings, path: '/appearance', staticData: { title: 'settings.appearance' }, component: () => null })
  const devices = createRoute({ getParentRoute: () => settings, path: '/devices', component: () => null })
  const project = createRoute({ getParentRoute: () => root, path: '/p/$project', staticData: { titleParam: 'project' }, component: () => null })
  const session = createRoute({ getParentRoute: () => root, path: '/s', component: () => <Named name="Fix the login bug" /> })
  const plain = createRoute({ getParentRoute: () => root, path: '/plain', component: () => null })
  const router = createRouter({
    routeTree: root.addChildren([inbox, settings.addChildren([appearance, devices]), project, session, plain]),
    history: createMemoryHistory({ initialEntries: [path] }),
  })
  render(<RouterProvider router={router} />)
  return router
}

afterEach(() => {
  setTitleCount(0)
  setPageTitle(null)
})

describe('DocumentTitle', () => {
  it('names the page from the deepest route that has a title, after the count prefix', async () => {
    const router = mount('/inbox')
    await act(() => router.load())
    expect(document.title).toBe('Inbox – Anycon')
    act(() => setTitleCount(3))
    expect(document.title).toBe('(3) Inbox – Anycon')
    await act(() => router.navigate({ to: '/settings/appearance' }))
    expect(document.title).toBe('(3) Appearance – Anycon')
    // 子路由没有名字：用上一级的
    await act(() => router.navigate({ to: '/settings/devices' }))
    expect(document.title).toBe('(3) Account settings – Anycon')
  })

  it('uses a path parameter as the name, and a name the page gives itself while it is shown', async () => {
    const router = mount('/p/anycon-web')
    await act(() => router.load())
    expect(document.title).toBe('anycon-web – Anycon')
    await act(() => router.navigate({ to: '/s' as never }))
    expect(document.title).toBe('Fix the login bug – Anycon')
    await act(() => router.navigate({ to: '/plain' as never }))
    expect(document.title).toBe('Anycon')
  })
})
