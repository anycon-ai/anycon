import type { TFunction } from 'i18next'
import { expect, it } from 'vitest'
import i18n from '@/i18n'
import { rpcError } from '@/test/fakeRpc'
import { flowError } from './errors'

const t = i18n.getFixedT('en') as unknown as TFunction

it('says the base does not exist when the node refuses it', () => {
  expect(flowError(rpcError('invalid', undefined, 'bad_base'), t)).toBe('That base does not exist in the repository.')
})
