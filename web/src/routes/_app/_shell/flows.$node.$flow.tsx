import { createFileRoute } from '@tanstack/react-router'
import { EditorPage } from '@/features/flows/editor/EditorPage'

export const Route = createFileRoute('/_app/_shell/flows/$node/$flow')({
  staticData: { title: 'flows.title' },
  component: function FlowRoute() {
    const { node, flow } = Route.useParams()
    return <EditorPage key={node + '/' + flow} node={node} id={flow} />
  },
})
