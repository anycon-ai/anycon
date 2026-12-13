import { createFileRoute } from '@tanstack/react-router'
import { FlowsPage } from '@/features/flows/library/FlowsPage'

export const Route = createFileRoute('/_app/_shell/flows/')({
  staticData: { title: 'flows.title' },
  component: FlowsPage,
})
