import { useEffect, useState } from 'preact/hooks'
import { span } from '../facts'
import { is_calm } from '../hop'
import type { Rule } from '../invariants'
import { title_of } from '../invariants'
import { to_inside } from '../links'
import { rules_in } from '../moves'
import { Agent, State, Words } from '../parts'
import type { RuleBook, Run } from '../store'
import { useClock } from '../store'

const key_ms = 40
const catch_up = 60

export function Typed({ text, is_last }: { text: string; is_last: boolean }) {
  const [shown, show] = useState(is_calm() || !is_last ? text : '')
  const is_same = text.startsWith(shown)
  const is_done = shown === text
  useEffect(() => {
    if (is_done) return
    if (is_calm()) return show(text)
    const timer = setInterval(() => show((old) => (text.startsWith(old) ? text.slice(0, old.length + Math.max(1, Math.ceil((text.length - old.length) / catch_up))) : text.slice(0, 1))), key_ms)
    return () => clearInterval(timer)
  }, [text, is_done])
  return <span class={is_last ? 'typed' : ''}><Words>{is_same ? shown : text.slice(0, 1)}</Words></span>
}

export function Writers({ writers, rules, books, promise, most }: { writers: { run: Run; text: string }[]; rules: Rule[]; books: RuleBook[]; promise: (run: Run) => string; most: number }) {
  const now = useClock(true)
  const live = writers.slice(0, most)
  const last = [...rules].sort((a, b) => b.added_ms - a.added_ms || b.id - a.id).slice(0, most - live.length)
  if (!live.length && !last.length) return null
  const by_id = new Map(books.map((book) => [book.id, title_of(book)]))
  return (
    <div class="writers">
      {live.map(({ run, text }) => {
        const said = rules_in(text)
        return (
          <a key={run.id} class="writer going" href={to_inside('run', run.id)}>
            <Agent size={36} does="write" seed={run.id} />
            <div>
              <Words kind="small" firm tone="work">{said.length > 1 ? `Writing rule ${said.length} now` : 'Writing a rule now'}</Words>
              <Typed key={said.length} text={said.at(-1) ?? ''} is_last />
              <Words kind="small" tone="quiet" cut>{`For: ${promise(run)}`}</Words>
            </div>
          </a>
        )
      })}
      {last.map((rule) => (
        <a key={rule.id} class="writer" href={to_inside('rule', String(rule.id))}>
          <div>
            <Words kind="small" firm tone="quiet">{`Written ${span(now - rule.added_ms)} ago`}</Words>
            <Words>{rule.words}</Words>
            {by_id.has(rule.book ?? 0) && <Words kind="small" tone="quiet" cut>{`In the book: ${by_id.get(rule.book!)}`}</Words>}
            <State kind={rule.kind} word={rule.said} />
          </div>
        </a>
      ))}
    </div>
  )
}
