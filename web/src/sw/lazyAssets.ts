// 不进预缓存、第一次用到时才缓存的静态资源（spec/web.md § 8）。
//
// shiki 的语法和主题文件加起来约 2.3 MB（44 个文件），超过整个预缓存的三分之一，大多数会话一个也用不到。放进预缓存，
// 首次安装和每次它们有变化的更新都要在后台整包下载，弱网下和页面自己的请求抢带宽。
// 构建时把这些块放到 `assets/shiki/`（`vite.config.ts` 的 `chunkFileNames`），预缓存清单跳过这个目录，
// service worker 对它走「缓存优先」：文件名带内容哈希，缓存过的永远不用再问 hub。
// 这个文件同时被 `vite.config.ts`（Node）和 service worker 引用，不能依赖任何运行环境的 API。

/** 按需缓存的 shiki 块所在的目录（相对站点根，结尾带 `/`）。 */
export const SHIKI_ASSET_DIR = 'assets/shiki/'

/** service worker 里这些块的缓存名。 */
export const SHIKI_CACHE = 'anycon-shiki'

/** 缓存里最多留这么多个文件，超出按最久未用淘汰。现在一套是 30 多个；版本更替后旧哈希的文件靠这个上限清掉。 */
export const SHIKI_CACHE_MAX_ENTRIES = 80

/** 语法和主题数据的模块：`@shikijs/langs|themes` 本身，和 `shiki/langs/*` 这类转出它们的薄壳。 */
const SHIKI_DATA_MODULE = /[\\/](?:@shikijs[\\/](?:langs|themes)|shiki[\\/]dist[\\/](?:langs|themes))[\\/]/

/** 构建出的一个块是否只包含 shiki 的语法 / 主题数据（是的话放进 `SHIKI_ASSET_DIR`）。 */
export function isShikiDataChunk(moduleIds: readonly string[]): boolean {
  return moduleIds.length > 0 && moduleIds.every((id) => SHIKI_DATA_MODULE.test(id))
}

/** service worker 收到的 GET 是否是同源的按需缓存块。 */
export function isLazyAsset(url: URL, origin: string): boolean {
  return url.origin === origin && url.pathname.startsWith(`/${SHIKI_ASSET_DIR}`)
}
