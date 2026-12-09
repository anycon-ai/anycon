/**
 * 斜杠命令插入：把 `/name ` 放到草稿开头。
 * 命令只在消息最开头、单独发送时才由 agent 执行，所以草稿开头已经是这个 agent 的某个命令（`known` 里的名字）时
 * 换掉它而不是叠加；开头是别的东西（`/tmp 满了`、`/Users/me/a.png 打不开` 这类路径）就原样留在命令后面。
 * 换掉时只吃掉旧命令后面的空格和制表符，换行保留。
 */
export function withCommand(text: string, name: string, known: readonly string[]): string {
  const draft = text.replace(/^\s+/, '')
  const lead = /^\/(\S+)(?=\s|$)[ \t]*/.exec(draft)
  const rest = lead?.[1] !== undefined && known.includes(lead[1]) ? draft.slice(lead[0].length) : draft
  return `/${name} ${rest}`
}
