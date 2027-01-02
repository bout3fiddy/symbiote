import { facts_of } from './facts'
import { doing, points_of } from './focus'
import { bugs_at, is_undecided, line_of, read_of, reason_of, rules_of, sources_of, take, twins_of, want } from './invariants'
import type { Line, Run, Yard } from './store'

const { line, sheet } = (await Bun.stdin.json()) as { line: Line; sheet: Omit<Yard, 'runs' | 'disputes'> & { runs: Run[]; disputes: Yard['disputes'] | null } }
const facts = facts_of({ ...sheet, disputes: sheet.disputes ?? [], runs: new Map(sheet.runs.map((run) => [run.id, run])) })
const { behaviours, rules } = rules_of(line, facts)

want('project', 'older')
want('project', 'newer')
take('project', 'newer', line)
take('project', 'older', null)

const at = (rule: (typeof rules)[number]) => [read_of(rule.looks[0]), bugs_at('sum.ts', rule)]
console.log(JSON.stringify({ points: points_of(facts).map((point) => point.title), word: doing(facts, 1).word, bugs: Object.fromEntries(facts.bugs.map((bug) => [bug.title, bug.word])), reports: rules.flatMap((rule) => (rule.behaviour?.words === 'Without a rule' ? [rule.words] : [])), others: Object.fromEntries(rules.flatMap((rule) => (rule.others.length ? [[rule.words, rule.others.map((bug) => bug.words)]] : []))), twins: Object.fromEntries(rules.map((rule) => [rule.words, twins_of(rule, rules).map((each) => each.words)])), misread: rules.flatMap((rule) => rule.flaws.flatMap((flaw) => flaw.misread ?? [])), sources: Object.fromEntries(rules.map((rule) => [rule.words, sources_of(rule)])), files: Object.fromEntries(rules.map((rule) => [rule.words, at(rule)])), said: Object.fromEntries(rules.map((rule) => [rule.words, rule.said])), closed: rules.filter((rule) => rule.kind === 'quiet').length, undecided: Object.fromEntries(rules.filter(is_undecided).map((rule) => [rule.words, reason_of(rule)])), headings: behaviours.map((each) => each.words), is_newest: line_of('project') === line }))
