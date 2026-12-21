// 在首帧前套用外观偏好。脚本在外置文件里，符合 hub 的 script-src 'self'。
;(function () {
  var prefs = {}
  try {
    var stored = JSON.parse(localStorage.getItem('anycon.prefs'))
    if (stored && (typeof stored.version !== 'number' || stored.version === 1)) prefs = stored.state || {}
  } catch {
    // localStorage 损坏或不可读时，仍然按系统深浅画出经典蓝。
  }

  var root = document.documentElement
  var palettes = document.currentScript.dataset.palettes.split(' ')
  var palette = palettes.includes(prefs.palette) ? prefs.palette : 'default'
  var scheme = prefs.theme === 'dark' || (prefs.theme !== 'light' && matchMedia('(prefers-color-scheme: dark)').matches) ? 'dark' : 'light'

  root.dataset.palette = palette
  root.classList.toggle('dark', scheme === 'dark')
  root.dataset.font = prefs.fontSize === 'sm' || prefs.fontSize === 'lg' ? prefs.fontSize : 'md'
  if (prefs.compact === true) root.dataset.compact = '1'

  var color = getComputedStyle(root).getPropertyValue('--bg').trim()
  document.querySelectorAll('meta[name="theme-color"]').forEach(function (meta) {
    meta.content = color
  })
  var schemeMeta = document.querySelector('meta[name="color-scheme"]')
  if (schemeMeta) schemeMeta.content = scheme
})()
