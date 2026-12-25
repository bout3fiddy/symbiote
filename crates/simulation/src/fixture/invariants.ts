import { bugs_of, type Facts } from './facts'
import { bugs_at, is_undecided, line_of, read_of, reason_of, rules_of, sources_of, take, twins_of, want } from './invariants'
import type { Line, Run } from './store'

const line = (await Bun.stdin.json()) as Line
const run = (id: number, steps: object[]) =>
  ({ id, file: 'sum.ts', home: 'sum.ts', title: `bug ${id}`, started_ms: id, finished_ms: id, end: { kind: 'failed', said: '', bug: ['open', 'Open'] }, steps }) as unknown as Run
const bugs = bugs_of([run(1, [{ action: 'prove', result: 'reproduced' }]), run(2, [])])
const { behaviours, rules } = rules_of(line, { bugs, by_path: new Map() } as unknown as Facts)

want('project', 'older')
want('project', 'newer')
take('project', 'newer', line)
take('project', 'older', null)

const at = (rule: (typeof rules)[number]) => [read_of(rule.looks[0]), bugs_at('sum.ts', rule)]
console.log(JSON.stringify({ reports: rules.flatMap((rule) => (rule.behaviour?.words === 'Without a rule' ? [rule.words] : [])), others: Object.fromEntries(rules.flatMap((rule) => (rule.others.length ? [[rule.words, rule.others.map((bug) => bug.words)]] : []))), twins: Object.fromEntries(rules.map((rule) => [rule.words, twins_of(rule, rules).map((each) => each.words)])), misread: rules.flatMap((rule) => rule.flaws.flatMap((flaw) => flaw.misread ?? [])), sources: Object.fromEntries(rules.map((rule) => [rule.words, sources_of(rule)])), files: Object.fromEntries(rules.map((rule) => [rule.words, at(rule)])), said: Object.fromEntries(rules.map((rule) => [rule.words, rule.said])), closed: rules.filter((rule) => rule.kind === 'quiet').length, undecided: Object.fromEntries(rules.filter(is_undecided).map((rule) => [rule.words, reason_of(rule)])), headings: behaviours.map((each) => each.words), is_newest: line_of('project') === line }))
