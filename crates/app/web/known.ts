import { useEffect, useMemo, useState } from 'preact/hooks'
import type { Facts } from './facts'
import { is_lost } from './facts'
import type { Rule } from './invariants'
import { line_of, rules_of, take, want } from './invariants'
import { api } from './links'
import type { Behaviour, Line, Run, RuleBook } from './store'
import { insist, useAnswer } from './store'
import type { Told } from './story'
import { short } from './text'

type Found = { behaviours: Behaviour[]; rules: Rule[] }
type Known = Found & { promises: Map<number | null, Behaviour>; more: number; more_behaviours: number; books: RuleBook[]; unfiled: number }

export function use_rules(facts: Facts): Known | null | undefined {
  const { project, boot, invariants } = facts.yard
  const [, turn] = useState(0)
  useEffect(() => {
    const at = `${boot} ${invariants}`
    want(project, at)
    return insist<Line>(`${project} invariants`, at, `/api/invariants?project=${encodeURIComponent(project)}`, (line) => take(project, at, line) && turn((n) => n + 1))
  }, [project, boot, invariants])
  const line = is_lost(facts.yard) ? null : line_of(project)
  return useMemo(() => line && { ...rules_of({ ...line, invariants: line.invariants.map((r) => (r.behaviour === 0 ? { ...r, words: short(r.words, 160) } : r)) }, facts), books: line.books ?? [], unfiled: line.unfiled ?? 0, more: line.invariants_total - line.invariants.length, more_behaviours: line.behaviours_total - line.behaviours.length }, [line, facts])
}

export const use_told = (run: Run | undefined) => useAnswer<Told>(run ? api('run', `id=${run.id}&at=${run.finished_ms ?? `${run.steps.length}-${run.steps.at(-1)?.result}`}`) : '')
