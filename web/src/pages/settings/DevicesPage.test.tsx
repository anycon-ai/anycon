import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, within } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import type { ApiDevice } from '@/api/types'
import { installFakeApi } from '@/test/fakeApi'
import { DevicesPage } from './DevicesPage'

afterEach(() => vi.unstubAllGlobals())

it('shows the registered mirror device name beside its Mirror chip', async () => {
  const device: ApiDevice = {
    id: 'mirror-id', kind: 'mirror', name: "laptop's mirror", platform: 'macOS',
    created_at_ms: 1, online: true, paired_with: [],
  }
  installFakeApi({ 'GET /api/devices': () => ({ body: [device] }) })
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  render(<QueryClientProvider client={client}><DevicesPage /></QueryClientProvider>)
  const row = within(await screen.findByTestId('device-row'))
  expect(row.getByText(device.name)).toBeInTheDocument()
  expect(row.getByText('Mirror')).toBeInTheDocument()
})
