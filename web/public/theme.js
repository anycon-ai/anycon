// 在首帧前套用主题 / 字号，避免闪白。偏好在 localStorage（zustand persist 的 anycon.prefs）。
// 单独成文件而不是内联在 index.html 里，这样 hub 的 CSP（script-src 'self'）不需要 'unsafe-inline' 或 hash。
// 浏览器界面也跟着实际用的主题：theme-color 两条都写成当前主题的 --bg，color-scheme 写成当前主题
// （用户选的主题和系统不同时，index.html 里按系统给的值不对）。颜色和 index.css、ThemeEffects 的 THEME_COLOR 一致。
try {
  var p = JSON.parse(localStorage.getItem('anycon.prefs') || '{}').state || {}
  var dark = p.theme === 'dark' || ((!p.theme || p.theme === 'system') && matchMedia('(prefers-color-scheme: dark)').matches)
  document.documentElement.classList.toggle('dark', dark)
  var metas = document.querySelectorAll('meta[name="theme-color"]')
  for (var i = 0; i < metas.length; i++) metas[i].setAttribute('content', dark ? '#121314' : '#ffffff')
  var scheme = document.querySelector('meta[name="color-scheme"]')
  if (scheme) scheme.setAttribute('content', dark ? 'dark' : 'light')
  if (p.fontSize) document.documentElement.dataset.font = p.fontSize
  if (p.compact) document.documentElement.dataset.compact = '1'
} catch (e) {}
