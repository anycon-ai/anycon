import type { NodeInfo } from '@/protocol'
import { cleanHintText } from './hint'

export function nodeSystemLabel({ os, platform }: NodeInfo): string {
  return os ? `${cleanHintText(os.name)}, ${cleanHintText(os.arch)}` : cleanHintText(platform)
}
