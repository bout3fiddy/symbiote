import { useRef, useState } from 'preact/hooks'
import { changed_in, painted } from '../changes'
import type { Facts } from '../facts'
import { ago, step_names } from '../facts'
import { api } from '../links'
import { Choice, Code, Prose, Words } from '../parts'
import { useAnswer } from '../store'
import type { Line, Note } from '../story'
import { short, told as prose } from '../text'

type Shown = { why: string; patch?: string; tests?: string[]; found?: string[] }
type Left = { step: string; at: number; reason: string; bugs: number[]; detail?: string }
export type CaseFile = { head: { previous?: Left[] }; attempts: (string | Shown)[]; edits?: Note[] | null }

const says = [{ tone: 'cut', word: 'Taken out' }, { tone: 'add', word: 'Added' }]
const reasons: Record<string, string> = {
  checks_failed: 'Its fix broke a test', no_valid_edit: 'No fix could be written for it', invalid_probe: 'Its test was wrong', wrong_invariant: 'It was under the wrong rule', rejected: 'Its fix was turned down',
  parted: 'The chunk was divided', proposed: 'The others went on without it', rule_or_files_changed: 'Its rule or files changed', not_enough_reviewers: 'Too few reviewers were left',
}

function patch_lines(patch: string): Line[] {
  const files: { path: string; rows: { tone: string; text: string; n: number }[] }[] = []
  for (const each of patch.split('\n')) {
    const tone = each[0] === '+' ? 'add' : each[0] === '-' ? 'cut' : ''
    if (tone) files.at(-1)?.rows.push({ tone, text: each.slice(1), n: 0 })
    else if (each.trim()) files.push({ path: each.trim(), rows: [] })
  }
  return files.filter(({ rows }) => rows.length).flatMap(({ path, rows }, k, all) => [{ n: null, text: path, tone: all[k - 1]?.path === path ? 'gap' : 'file' }, ...painted(rows, path).map((line) => ({ ...line, n: null }))])
}

function ways_of(found: string[]): string[] {
  return found.flatMap((each) => {
    try {
      const all: unknown = JSON.parse(each)
      return Array.isArray(all) ? all.flatMap((one: { closed?: boolean; way?: string }) => (one?.way && !one.closed ? [one.way] : [])) : [each]
    } catch {
      return [each]
    }
  })
}

function title_of(why: string): string {
  const test = /^\(fail\) (.+?)(?: \[[\d.]+ ?m?s\])?$/m.exec(why)?.[1]
  const said = short(why.replace(/^Reject(?:ed)?: /, ''), 130)
  return test ? `Broke a test: ${test}` : /^[a-z]+ /.test(said) ? said.slice(0, 1).toUpperCase() + said.slice(1) : said
}

function Try({ shown }: { shown: Shown }) {
  const [picked, pick] = useState('')
  const ways = ways_of(shown.found ?? [])
  const tests = (shown.tests ?? []).flatMap((each) => changed_in(each)).flatMap(({ path, rows }) => [{ n: null, text: path, tone: 'file' }, ...rows])
  const patch = patch_lines(shown.patch ?? '')
  const options = [...(patch.length ? ['The fix'] : []), 'Why', ...(ways.length ? ['Still open'] : []), ...(tests.length ? ['The test'] : [])]
  const view = options.includes(picked) ? picked : options[0]!
  return (
    <div class="tried-in">
      <div onClick={(e) => pick((e.target as Element).closest('a')?.getAttribute('layer-name') ?? view)}><Choice options={options} value={view} hrefs={[]} /></div>
      {view === 'The fix' ? <Code says={says} lines={patch} /> : view === 'The test' ? <Code says={[]} lines={tests} /> : <div class="read"><Prose kind="small" blocks={view === 'Why' ? prose(shown.why, 1400) : ways.flatMap((way) => prose(way, 500).map((block) => ({ ...block, kind: 'item' as const })))} /></div>}
    </div>
  )
}

export function use_case(row: number | undefined, version: string): CaseFile | null {
  const heard = useAnswer<CaseFile>(row ? api('case', `bug=${row}&at=${version}`) : '')
  const kept = useRef<{ row: number | undefined; file: CaseFile } | null>(null)
  if (heard) kept.current = { row, file: heard }
  return heard ?? (kept.current?.row === row ? kept.current?.file ?? null : null)
}

export function Tried({ facts, file, now }: { facts: Facts; file: CaseFile; now: number }) {
  const [open, turn] = useState(-1)
  const all = file.attempts.map((each): Shown => (typeof each === 'string' ? { why: each } : each))
  const left = file.head.previous ?? []
  const by_id = new Map(facts.yard.rows.map((each) => [each.id, each]))
  const count = (patch: string, mark: string) => patch.split('\n').filter((line) => line.startsWith(mark)).length
  return (
    <>
      {all.length > 0 && (
        <section class="tried" aria-label="Tries that failed">
          <span class="tried-top"><Words kind="title">Failed tries</Words><Words kind="title" tone="bug">{String(all.length)}</Words></span>
          <ol>
            {all.map((shown, k) => (
              <li key={k}>
                <button onClick={() => turn(open === k ? -1 : k)} aria-expanded={open === k}>
                  <Words firm tone="quiet">{String(k + 1)}</Words>
                  <Words firm={open === k}>{title_of(shown.why)}</Words>
                  {shown.patch ? <span class="tried-size"><Words kind="small" firm tone="good">{`+${count(shown.patch, '+')}`}</Words><Words kind="small" firm tone="bug">{`-${count(shown.patch, '-')}`}</Words></span> : <span />}
                </button>
                {open === k && <Try shown={shown} />}
              </li>
            )).reverse()}
          </ol>
        </section>
      )}
      {left.length > 0 && (
        <section class="tried" aria-label="Chunks it left">
          <span class="tried-top"><Words kind="title">Chunks it left</Words><Words kind="title">{String(left.length)}</Words></span>
          <ol>
            {left.map(({ step, at, reason, bugs, detail }) => (
              <li key={`${at} ${reason}`} title={bugs.map((id) => by_id.get(id)?.title ?? '').filter(Boolean).join('\n')}>
                <span class="tried-left"><Words firm>{step_names[step] ?? step}</Words><Words>{detail ? short(detail, 130) : reasons[reason] ?? reason.replaceAll('_', ' ')}</Words><Words kind="small" tone="quiet">{ago(at, now)}</Words></span>
              </li>
            )).reverse()}
          </ol>
        </section>
      )}
    </>
  )
}
