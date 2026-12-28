export type Move = { nr: number; command: string; code: number | null; is_done: boolean }
export type Trail = { run: number; who: string; total: number; moves: Move[]; writes?: string }
export type Verb = 'Reading' | 'Searching' | 'Testing' | 'Writing'
export type Hop = { nr: number; verb: Verb; path: string; from: number; to: number; word: string }

const hops_most = 6
const paths_most = 3
const is_test = /\b(bun (run )?test|vitest|jest|pytest|cargo (test|run)|go test|npm (run )?test|npx tsc|tsc\b|bunx tsc|playwright test)/
const is_search = /^\s*(git grep|rg|grep|egrep|find|ls|fd|wc|tree)\b/
const is_write = /\bsed -i|\btee\b|\bgit apply\b|\bpatch\b|\bmv\b|\brm\b|\bcp\b/
const writes = /write_text|writeFile|Bun\.write|\.write\(|open\([^)]*['"][wa]['"]/
const is_git = /^\s*git (show|diff)\b/
const range = /(\d+)\s*,\s*(\d+)\s*p/
const heredoc = /<<-?\s*['"]?(\w+)['"]?([^\n]*)\n([\s\S]*?)(?:\n\1\b|$)/g
const named = /(?:[\w@.+-]+\/)+[\w@.+-]*\.\w+|(?<![\w*{.}])[\w@+-]+\.(?:ts|tsx|js|jsx|rs|py|go|css|html|md|json|tla|sql|toml)\b/g

const tidy = (path: string) => path.replace(/^(?:\.\/)+/, '').replace(/^(?:~|\/home\/[^/]+)\/[^/]+\//, '')

function paths_in(text: string): string[] {
  const found = (text.match(named) ?? []).map(tidy).filter((path) => !path.startsWith('/') && !path.startsWith('tmp/') && !path.startsWith('..'))
  return [...new Set(found)]
}

function pieces(command: string): string[] {
  const out = ['']
  let quote = ''
  for (let k = 0; k < command.length; k += 1) {
    const [at, next] = [command[k]!, command[k + 1]]
    if (quote) quote = at === quote ? '' : quote
    else if (at === "'" || at === '"') quote = at
    else if (at === ';' || at === '\n' || (at === '&' && next === '&') || (at === '|' && next === '|')) {
      out.push('')
      k += Number(next === at && at !== ';' && at !== '\n')
      continue
    }
    out[out.length - 1] += at
  }
  return out.map((each) => each.trim()).filter((each) => each && !/^(cd|echo|printf|true|set|export)\b/.test(each))
}

const plain = (text: string) => text.replace(/(['"]).*?\1/g, (all) => (/^['"][\w@./+-]+\.\w+['"]$/.test(all) ? all : ' '))
const word_in = (text: string) => (/(['"])(.*?)\1/.exec(text)?.[2] ?? '').split(/\\?\|/)[0]!.replace(/\\[bB]|[\\^$()[\]{}*+?]/g, '').trim().slice(0, 40)

export function hops_of({ nr, command }: Move): Hop[] {
  const drafts: Hop[] = []
  const rest = command.replace(heredoc, (all, _mark: string, tail: string, body: string, at: number) => {
    const head = command.slice(command.lastIndexOf('\n', at) + 1, at)
    const target = [...paths_in((/>\s*(\S+)/.exec(head + tail) ?? [])[1] ?? ''), ...(writes.test(body) ? paths_in(body) : [])]
    for (const path of target.slice(0, paths_most)) drafts.push({ nr, verb: 'Writing', path, from: 0, to: 0, word: '' })
    return all.includes('\n') ? '\n' : ' '
  })
  const found = pieces(rest).flatMap((piece): Hop[] => {
    const verb: Verb = is_test.test(piece) ? 'Testing' : is_write.test(plain(piece)) ? 'Writing' : is_search.test(piece) ? 'Searching' : 'Reading'
    const paths = paths_in(plain(piece)).slice(0, paths_most)
    const lines = verb === 'Reading' ? range.exec(piece) : null
    const [from, to] = lines ? [Number(lines[1]), Number(lines[2])] : [0, 0]
    const word = verb === 'Searching' ? word_in(piece) : ''
    if (!paths.length && verb === 'Reading') return is_git.test(piece) ? [{ nr, verb, path: '', from: 0, to: 0, word: 'the latest change' }] : []
    if (!paths.length) return [{ nr, verb, path: '', from: 0, to: 0, word }]
    return paths.map((path) => ({ nr, verb, path, from: Math.max(from, 0), to: Math.max(from, to), word }))
  })
  return [...drafts, ...found].slice(0, hops_most)
}

export const place_of = (path: string, known: { has(path: string): boolean }): string => {
  const source = path.replace(/(_\w+)?\.(test|spec)\.(\w+)$/, '.$3')
  return [path, source, source.replace(/\.ts$/, '.tsx'), path.replace(/\.(test|spec)\./, '.')].find((each) => known.has(each)) ?? ''
}

export function said_of({ verb, path, from, to, word }: Hop): string {
  const name = path.slice(path.lastIndexOf('/') + 1)
  if (verb === 'Searching') return `${verb}${word ? ` for ${word}` : ''}${name ? ` in ${name}` : ''}`
  if (verb === 'Testing') return name ? `Running ${name}` : 'Running the tests'
  return `${verb} ${name || word}${to > 0 ? `, lines ${from} to ${to}` : ''}`
}

export function rules_in(text: string): string[] {
  return [...text.matchAll(/"words"\s*:\s*"((?:[^"\\]|\\.)*)/g)].map(([, words]) => {
    try {
      return JSON.parse(`"${words}"`) as string
    } catch {
      return words!
    }
  }).filter(Boolean)
}
