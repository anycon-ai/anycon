import { createFileRoute } from '@tanstack/react-router'
import { NodesPage } from '@/pages/NodesPage'

export const Route = createFileRoute('/_app/_shell/nodes')({
  staticData: { title: 'nodeList.title' },
  component: NodesPage,
})
