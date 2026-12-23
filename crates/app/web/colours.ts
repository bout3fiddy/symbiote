export type Bit = { text: string; kind: '' | 'word' | 'string' | 'value' | 'call' | 'remark'; hot?: boolean }

type Grammar = { words: Set<string>; values: Set<string>; remark: '//' | '#' | ''; block: boolean; quotes: string; tall: string; char: boolean; pattern: boolean }

const set = (list: string) => new Set(list.split(' '))
const make = (words: string, values: string, more: Partial<Grammar>): Grammar => ({ words: set(words), values: set(values), remark: '//', block: true, quotes: '"', tall: '', char: false, pattern: false, ...more })

const script = make(
  'abstract any as async await boolean break case catch class const continue debugger declare default delete do else enum export extends finally for from function get if implements import in infer instanceof interface keyof let namespace never new number of override private protected public readonly return satisfies set static string super switch this throw try type typeof unknown var void while yield',
  'true false null undefined NaN Infinity', { quotes: '\'"`', tall: '`', pattern: true },
)
const c = make(
  'auto bool break case char class const constexpr continue default delete do double else enum explicit extern float for goto if inline int long namespace new operator private protected public return short signed sizeof static struct switch template this throw try catch typedef typename union unsigned using virtual void volatile while fun val var when object data override package import interface final extends implements boolean byte abstract',
  'true false null nullptr NULL', { char: true },
)
const grammars: [string, Grammar][] = [
  ['ts tsx mts cts js jsx mjs cjs typescript javascript', script],
  ['json jsonc', make('', 'true false null', {})],
  ['py pyi python', make('and as assert async await break case class continue def del elif else except finally for from global if import in is lambda match nonlocal not or pass raise return try while with yield self', 'True False None', { remark: '#', block: false, quotes: '\'"' })],
  ['rs rust', make('as async await break const continue crate dyn else enum extern fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait type unsafe use where while', 'true false None Some Ok Err', { tall: '"', char: true })],
  ['go golang', make('break case chan const continue default defer else fallthrough for func go goto if import interface map package range return select struct switch type var', 'true false nil iota', { quotes: '"`', tall: '`', char: true })],
  ['zig', make('align allowzero and anyframe anytype asm break callconv catch comptime const continue defer else enum errdefer error export extern fn for if inline linksection noalias noinline nosuspend opaque or orelse packed pub resume return struct suspend switch test threadlocal try union unreachable usingnamespace var volatile while', 'true false null undefined', { block: false, char: true })],
  ['swift', make('actor as associatedtype async await break case catch class continue default defer deinit do else enum extension fallthrough fileprivate for func guard if import in init inout internal is let operator private protocol public repeat rethrows return self Self static struct subscript super switch throw throws try typealias var where while', 'true false nil', {})],
  ['sh bash zsh shell console', make('case declare do done elif else esac exit export fi for function if in local readonly return select then unset until while', 'true false', { remark: '#', block: false, quotes: '\'"', tall: '\'"' })],
  ['rb ruby', make('alias and begin break case class def do else elsif end ensure for if in module next not or redo rescue retry return self super then undef unless until when while yield', 'true false nil', { remark: '#', block: false, quotes: '\'"' })],
  ['css scss', make('', '', { remark: '', quotes: '\'"' })],
  ['c h cc cpp cxx hpp java kt cs', c],
]

const grammar_of = (path: string) => grammars.find(([ends]) => ends.split(' ').includes(path.slice(path.lastIndexOf('.') + 1).toLowerCase()))?.[1]

const soft: Record<string, RegExp> = { type: /\s+[\w$]/y, get: /\s+[\w$[]/y, set: /\s+[\w$[]/y, from: /\s*['"]/y, of: /\s/y, any: /[^(:]/y, number: /[^(:]/y, string: /[^(:]/y, boolean: /[^(:]/y }

const name_at = /[\p{L}_$@][\p{L}\p{N}_$]*/uy
const number_at = /(?:0[xX][\da-fA-F_]+|0[bB][01_]+|0[oO][0-7_]+|\d[\d_]*(?:\.\d[\d_]*)?(?:[eE][+-]?\d+)?)\w*/y
const char_at = /'(?:\\[^\n]{1,9}?|[^\\'\n])'/y
const pattern_at = /\/(?![/*])(?:\\[^\n]|\[(?:\\[^\n]|[^\]\\\n])*\]|[^/\\[\n])+\/[a-z]*/y

const page_at = /[\p{L}\d][^<>{}();=]*(?=[<{])/uy

const match = (rule: RegExp, code: string, at: number) => {
  rule.lastIndex = at
  return rule.exec(code)?.[0] ?? ''
}

function quoted(code: string, at: number, tall: boolean): number {
  const mark = code[at]!
  const three = code.startsWith(mark.repeat(3), at) && mark !== '`'
  const end = three ? mark.repeat(3) : mark
  for (let k = at + end.length; k < code.length; k += 1) {
    if (code[k] === '\\') k += 1
    else if (code.startsWith(end, k)) return k + end.length
    else if (code[k] === '\n' && !tall && !three) return at
  }
  return tall || three ? code.length : at
}

function template(code: string, at: number): { end: number; open: boolean } {
  for (let k = at; k < code.length; k += 1) {
    if (code[k] === '\\') k += 1
    else if (code[k] === '`') return { end: k + 1, open: false }
    else if (code[k] === '$' && code[k + 1] === '{') return { end: k + 2, open: true }
  }
  return { end: code.length, open: false }
}

function read(code: string, g: Grammar): Bit[] {
  const bits: Bit[] = []
  const holes: number[] = []
  let before = ''
  const push = (kind: Bit['kind'], end: number, at: number) => {
    const text = code.slice(at, end)
    const last = bits.at(-1)
    if (last && last.kind === kind) last.text += text
    else bits.push({ text, kind })
    if (kind !== 'remark' && text.trim()) before = text.trimEnd()
    return end
  }
  for (let at = 0; at < code.length;) {
    const char = code[at]!
    if (/\s/.test(char)) { at = push('', at + 1, at); continue }
    if (g.block && code.startsWith('/*', at)) { const end = code.indexOf('*/', at + 2); at = push('remark', end < 0 ? code.length : end + 2, at); continue }
    if (g.remark && code.startsWith(g.remark, at) && (g.remark === '//' || at === 0 || /[\s;]/.test(code[at - 1]!))) { const end = code.indexOf('\n', at); at = push('remark', end < 0 ? code.length : end, at); continue }
    if (g.pattern && (char === '`' || (char === '}' && holes.at(-1) === 0))) {
      if (char === '}') holes.pop()
      const { end, open } = template(code, at + 1)
      if (open) holes.push(0)
      at = push('string', end, at)
      continue
    }
    if (holes.length && (char === '{' || char === '}')) holes[holes.length - 1]! += char === '{' ? 1 : -1
    if (g.char && char === "'") { const found = match(char_at, code, at); at = push(found ? 'string' : '', at + (found.length || 1), at); continue }
    if (g.quotes.includes(char) && !(char === "'" && /\w/.test(code[at - 1] ?? ''))) { const end = quoted(code, at, g.tall.includes(char)); at = push(end > at ? 'string' : '', Math.max(end, at + 1), at); continue }
    if (g.pattern && char === '/' && (!before || /[(,=:[!&|?{};+>]$|\breturn$/.test(before))) { const found = match(pattern_at, code, at); if (found) { at = push('string', at + found.length, at); continue } }
    if (g.pattern && />$/.test(before) && !/=>$/.test(before)) { const found = match(page_at, code, at); if (found) { at = push('', at + found.length, at); continue } }
    const number = /\d/.test(char) ? match(number_at, code, at) : ''
    if (number) { at = push('value', at + number.length, at); continue }
    const name = match(name_at, code, at)
    if (!name) { at = push('', at + 1, at); continue }
    const member = code[at - 1] === '.' && code[at - 2] !== '.'
    const end = at + name.length
    const label = g.pattern && code[end] === ':' && /[{,;]$/.test(before)
    const known = !member && !label && g.words.has(name) && !(g.pattern && soft[name] && end < code.length && !match(soft[name]!, code, end))
    const kind = !member && !label && g.values.has(name) ? 'value' : known ? 'word' : code[end] === '(' ? 'call' : ''
    at = push(kind, end, at)
  }
  return bits
}

export function coloured(code: string, path: string): Bit[][] {
  const g = grammar_of(path)
  const rows: Bit[][] = [[]]
  for (const bit of g && code.length < 1_000_000 ? read(code, g) : [{ text: code, kind: '' as const }]) {
    bit.text.split('\n').forEach((text, k) => {
      if (k > 0) rows.push([])
      if (text) rows.at(-1)!.push({ text, kind: bit.kind })
    })
  }
  return rows
}

export function later(bits: Bit[], from: number): Bit[] {
  let left = from
  return bits.flatMap((bit) => {
    const text = bit.text.slice(left)
    left = Math.max(0, left - bit.text.length)
    return text ? [{ ...bit, text }] : []
  })
}

export function heated(bits: Bit[], from: number, to: number): Bit[] {
  const out: Bit[] = []
  let at = 0
  for (const bit of bits) {
    const cuts = [0, from - at, to - at, bit.text.length].map((k) => Math.min(bit.text.length, Math.max(0, k)))
    for (let k = 0; k < 3; k += 1) if (cuts[k + 1]! > cuts[k]!) out.push({ text: bit.text.slice(cuts[k], cuts[k + 1]), kind: bit.kind, ...(k === 1 ? { hot: true } : {}) })
    at += bit.text.length
  }
  return out
}
