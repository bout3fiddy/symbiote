import type { Line } from './story'
import { coloured } from './colours'

export type Block = { kind: 'said' | 'item' | 'head' | 'code'; text: string; mark: string; lines: Line[] }

const block = (kind: Block['kind'], text: string, mark = '', lines: Line[] = []): Block => ({ kind, text, mark, lines })
const item = /^\s*([-*+•]|\d{1,3}[.)])\s+(\S.*)$/
const head = /^\s{0,3}#{1,6}\s+(.*?)#*\s*$/

export function blocks_of(text: string): Block[] {
  const out: Block[] = []
  const lines = text.replaceAll('\r\n', '\n').split('\n')
  let open = false
  for (let k = 0; k < lines.length; k += 1) {
    const line = lines[k]!
    const fence = line.match(/^\s*(`{3,}|~{3,})\s*([\w+#.-]*)\s*$/)
    if (fence) {
      const end = lines.findIndex((each, n) => n > k && each.trim().startsWith(fence[1]!))
      const code = lines.slice(k + 1, end < 0 ? lines.length : end).join('\n')
      out.push(block('code', '', '', coloured(code, `.${fence[2]}`).map((bits) => ({ n: null, text: '', tone: '', bits }))))
      k = end < 0 ? lines.length : end
      open = false
      continue
    }
    const [listed, titled] = [line.match(item), line.match(head)]
    if (!line.trim()) open = false
    else if (listed) { out.push(block('item', listed[2]!, /\d/.test(listed[1]!) ? listed[1]! : '')); open = true }
    else if (titled) { out.push(block('head', titled[1]!)); open = false }
    else if (open) out.at(-1)!.text += ` ${line.trim()}`
    else { out.push(block('said', line.trim())); open = true }
  }
  return out
}

export function short(text: string, most = 220): string {
  const plain = text.replace(/\s*\((?:[^()]*\.\w+:\d[^()]*)\)/g, '').replace(/\s+/g, ' ').trim()
  let kept = ''
  for (const each of plain.split(/(?<=[.!?])\s+(?=[A-Z`*]|[\w-]+\/)/)) {
    if (kept.length >= most / 2 && kept.length + each.length > most) break
    kept = kept ? `${kept} ${each}` : each
  }
  if (kept.length <= most + 80) return kept
  const cut = kept.slice(0, most).replace(/\s\S*$/, '')
  return `${(cut.split('`').length - 1) % 2 ? cut.slice(0, cut.lastIndexOf('`')).trimEnd() : cut}…`
}

export function log_lines(text: string, most = 18): Line[] {
  const compared = /^- Expected\s+- \d/m.test(text)
  const rows = text.trim().split('\n').filter((line) => !/^\s*(\d+ \||\|\s*\^|at |Call log:)/.test(line)).map((line): Line => {
    const bad = /^\s*(\(fail\)|error\b|\w*Error:|>|✗|×|FAIL|Received|\d+\) )/.test(line) || (compared && line.startsWith('+'))
    return { n: null, text: line, tone: bad ? 'mark' : /^\s*Expected/.test(line) || (compared && line.startsWith('-')) ? 'good' : '' }
  })
  return rows.length > most ? [...rows.slice(0, most), { n: null, text: '', tone: 'gap' }] : rows
}

const is_log = (text: string) => /^\s*(\(fail\)|at .+:\d+|error:|\w*Error:|[-+] (Expected|Received))/m.test(text) && text.includes('\n')

export function told(text: string, most = 220): Block[] {
  if (is_log(text)) return [block('code', '', '', log_lines(text))]
  const out: Block[] = []
  let left = most
  for (const each of blocks_of(text)) {
    if (left <= 0) break
    const said = each.kind === 'code' ? '' : short(each.text, left)
    out.push(each.kind === 'code' ? each : { ...each, text: said })
    left -= said.length
  }
  return out.filter((each) => each.text || each.lines.length)
}
