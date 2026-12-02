import { createFileRoute } from '@tanstack/react-router'
import { SettingsLayout } from '@/components/SettingsLayout'

export const Route = createFileRoute('/_app/_shell/settings')({ staticData: { title: 'settings.title' }, component: SettingsLayout })
