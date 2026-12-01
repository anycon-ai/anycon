import { readFileSync, writeFileSync } from 'node:fs'

const color = JSON.parse(readFileSync(new URL('./tokens/color.json', import.meta.url), 'utf8'))
const lines = Object.entries(color).map(([name, value]) => `  --${name}: ${value};`)
writeFileSync(new URL('./tokens.css', import.meta.url), `:root {\n${lines.join('\n')}\n}\n`)
console.log(`wrote ${lines.length} color tokens`)
