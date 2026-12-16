// 按需缓存的 shiki 块：构建时怎么认、service worker 里怎么认（spec/web.md § 8）。
import { describe, expect, it } from 'vitest'
import { isLazyAsset, isShikiDataChunk, SHIKI_ASSET_DIR } from './lazyAssets'

const ORIGIN = 'https://hub.example'
const NM = '/repo/node_modules/.bun/shiki@4.6.1/node_modules'

describe('isShikiDataChunk', () => {
  it('takes chunks made only of shiki grammars and themes, including the shiki/langs re-export shells', () => {
    expect(isShikiDataChunk([`${NM}/@shikijs/langs/dist/cpp.mjs`, `${NM}/@shikijs/langs/dist/c.mjs`, `${NM}/shiki/dist/langs/cpp.mjs`])).toBe(true)
    expect(isShikiDataChunk([`${NM}/@shikijs/themes/dist/dark-plus.mjs`, `${NM}/shiki/dist/themes/dark-plus.mjs`])).toBe(true)
    expect(isShikiDataChunk(['C:\\repo\\node_modules\\@shikijs\\langs\\dist\\go.mjs'])).toBe(true)
  })

  it('leaves the highlighter itself, app code and mixed chunks in the precache', () => {
    expect(isShikiDataChunk([`${NM}/@shikijs/core/dist/index.mjs`])).toBe(false)
    expect(isShikiDataChunk([`${NM}/@shikijs/engine-javascript/dist/index.mjs`])).toBe(false)
    expect(isShikiDataChunk([`${NM}/@shikijs/langs/dist/go.mjs`, '/repo/web/src/lib/highlight.ts'])).toBe(false)
    expect(isShikiDataChunk([])).toBe(false)
  })
})

describe('isLazyAsset', () => {
  it('matches same-origin files under the shiki directory only', () => {
    expect(isLazyAsset(new URL(`${ORIGIN}/${SHIKI_ASSET_DIR}cpp-abc.js`), ORIGIN)).toBe(true)
    expect(isLazyAsset(new URL(`${ORIGIN}/assets/index-abc.js`), ORIGIN)).toBe(false)
    expect(isLazyAsset(new URL(`${ORIGIN}/assets/shikix.js`), ORIGIN)).toBe(false)
    expect(isLazyAsset(new URL(`https://cdn.example/${SHIKI_ASSET_DIR}cpp-abc.js`), ORIGIN)).toBe(false)
  })
})
