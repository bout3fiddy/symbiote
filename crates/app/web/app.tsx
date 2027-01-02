import { render } from 'preact'
import { flushSync } from 'preact/compat'
import { useEffect, useMemo, useState } from 'preact/hooks'
import type { Facts } from './facts'
import { halt, is_left, recover, restore } from './chunk'
import { facts_of, wake_of } from './facts'
import { doing } from './focus'
import { Guide, workers_of, Working } from './crew'
import { watch } from './hop'
import { follow, Pop } from './pop'
import { enter, root_of, to_outside } from './links'
import { Empty, Mark, State, Switch, Tabs } from './parts'
import { span } from './facts'
import { ask, dig, lost, minute_ms, start, useClock, useWake, useYards, want } from './store'
import { Cut, Landing, Opening } from './views/loads'
import { Now } from './views/now'

type Rest = typeof import('./views/rest')
type Tab = 'Home' | 'Now' | 'Invariants' | 'Bugs'
type Place = [project: string, view: string, rest: string, inside: string]

const tab_of: Record<string, Tab> = { home: 'Home', now: 'Now', file: 'Home', invariants: 'Invariants', invariant: 'Invariants', bugs: 'Bugs', bug: 'Bugs', run: 'Now' }
const again_ms = 5000
const moved = new Set(['code', 'performance'])
const build = new URL(import.meta.url).searchParams.get('v') ?? ''
const way = { build, kept: () => sessionStorage, reach: (cut: AbortController) => ask('/api/projects', cut), reload: () => location.reload() }
const load = (again: number): Promise<Rest> => (again ? import(`/rest.js?v=${build}&again=${again}`) : import('./views/rest'))

function read(): Place {
  const [, project = '', view = '', rest = '', ...inside] = location.hash.split('/')
  try {
    if (moved.has(view)) return [decodeURIComponent(project), 'home', '', view === 'code' && rest ? `area:${decodeURIComponent(rest)}` : '']
    if (view === 'rules') return [decodeURIComponent(project), 'invariants', decodeURIComponent(rest), decodeURIComponent(inside.join('/'))]
    return [decodeURIComponent(project), view || 'home', decodeURIComponent(rest), decodeURIComponent(inside.join('/'))]
  } catch {
    return ['', 'home', '', '']
  }
}

const calm = matchMedia('(prefers-reduced-motion: reduce)')

function useRoute(): Place {
  const [at, go] = useState(read)
  useEffect(() => {
    let last = read()
    const spots = new Map<string, number>()
    let hash = location.hash
    const turn = () => {
      spots.set(hash, scrollY)
      hash = location.hash
      const next = read()
      if (next.slice(0, 3).join('/') === last.slice(0, 3).join('/')) {
        last = next
        return go(next)
      }
      if (next[0] === last[0] && next[1] === 'invariants' && last[1] === 'invariants') {
        last = next
        flushSync(() => go(next))
        if (innerWidth < 1000) scrollTo(0, spots.get(hash) ?? 0)
        return
      }
      const change = () => {
        flushSync(() => go(next))
        if (next[0] !== last[0] || next[1] !== last[1] || next[1] !== 'now') scrollTo(0, spots.get(hash) ?? 0)
        last = next
      }
      if (document.startViewTransition && !calm.matches && document.visibilityState === 'visible') document.startViewTransition(change)
      else change()
    }
    history.scrollRestoration = 'manual'
    addEventListener('hashchange', turn)
    return () => removeEventListener('hashchange', turn)
  }, [])
  return at
}

function useSize(): number {
  const [size, set] = useState(innerWidth)
  useEffect(() => {
    const read = () => set(innerWidth)
    addEventListener('resize', read)
    return () => removeEventListener('resize', read)
  }, [])
  return size
}

function Body({ all: { Bugs, BugView, FileView, Home, Invariants, InvariantView, RunView }, facts, view, rest, now, size }: { all: Rest; facts: Facts; view: string; rest: string; now: number; size: number }) {
  switch (view) {
    case 'file': return <FileView facts={facts} path={rest} now={now} key={rest} />
    case 'invariants': return <Invariants facts={facts} asked={rest} size={size} />
    case 'invariant': return <InvariantView facts={facts} id={Number(rest)} now={now} size={size} key={rest} />
    case 'bugs': return <Bugs narrow={size < 700} facts={facts} kind={rest} now={now} key={rest} />
    case 'bug': return <BugView facts={facts} id={Number(rest)} now={now} key={rest} />
    case 'run': return <RunView facts={facts} id={Number(rest)} key={rest} />
  }
  return <Home facts={facts} now={now} size={size} />
}

function App() {
  const { names, yards, here, heard_ms } = useYards()
  const at = useRoute()
  const [asked, view, rest, inside] = at
  const size = useSize()
  const [all, bring] = useState<Rest | null>(null)
  const [is_cut, cut] = useState(false)
  const [again, ask_again] = useState(0)
  const narrow = size < 700
  const only = names?.length === 1 ? names[0]! : ''
  const project = asked || only
  const known = project !== '' && (names?.includes(project) ?? false)
  const yard = known ? yards.get(project) : undefined
  const facts = useMemo(() => (yard ? facts_of(yard) : null), [yard])
  const now = useClock(true, minute_ms)
  useWake(facts ? wake_of(facts, now) : Infinity)
  const InsideView = all?.InsideView
  const can_show = InsideView && facts && (!facts.yard.lean || inside.startsWith('run:'))
  const is_light = view === 'now' && !rest
  const needs_all = !is_light || (inside !== '' && !inside.startsWith('run:')) || (size >= 700 && innerHeight >= 500)
  const shown = (names ?? []).flatMap((name) => yards.get(name) ?? [])
  const whole = all ? shown.filter(({ lean }) => !lean) : []
  const waiting = (names ?? []).filter((name) => !whole.some((each) => each.project === name))
  const busy = project ? (facts ? doing(facts, now) : null) : shown.some((y) => y.active.length > 0) ? { kind: 'working' as const, word: 'Working' } : null
  const tab = tab_of[view] ?? 'Home'
  const workers = useMemo(() => (project ? [facts].flatMap((each) => each ?? []) : shown.map(facts_of)).flatMap(workers_of), [facts, project, shown.map((y) => `${y.project} ${y.boot} ${y.version}`).join()])
  enter(project)
  useEffect(() => {
    document.title = project ? `${project}, Symbiote` : 'Symbiote'
    if (names && asked && !names.includes(asked) && tab_of[asked]) location.replace(`${root_of(names[0]!)}${location.hash.slice(1)}`)
    else if (names) want(project ? [project] : names)
  }, [project, names])
  useEffect(() => {
    if (names && (known || !project) && needs_all) for (const name of project ? [project] : names) dig(name)
  }, [names, project, known, needs_all])
  useEffect(() => {
    if (names && !all) load(again).then((rest) => (restore(way), bring(rest)), () => cut(true))
  }, [names !== null, again])
  const has_gap = is_cut && !(is_light && !inside)
  const retry = has_gap ? () => (halt(), cut(false), ask_again((n) => n + 1)) : undefined
  useEffect(() => {
    if (!has_gap || !is_left(way)) return
    const timer = setTimeout(() => void recover(way).catch(lost), again_ms)
    addEventListener('hashchange', halt)
    return () => {
      clearTimeout(timer)
      removeEventListener('hashchange', halt)
      halt()
    }
  }, [has_gap, names, at])
  const tabs = known && <Tabs place={narrow ? 'bottom' : 'top'} view={tab} root={root_of(project)} />
  return (
    <Working.Provider value={(facts || !project) && names ? workers : null}>
      <header class="top">
        <a class="plain" href="#/" aria-label="Symbiote, all projects"><Mark word={!known || size >= 1000} /></a>
        {known && <Switch name={project} href="#/" />}
        {!narrow && tabs}
        {!narrow && known && <Guide tab={tab} low={false} busy={workers.length > 0} />}
        <span class="state">{!here ? <State kind="open" word={heard_ms && now - heard_ms > minute_ms ? `Seen ${span(now - heard_ms)} ago` : 'Not connected'} /> : busy && <State kind={busy.kind} word={busy.word} />}</span>
      </header>
      <main>
        {!names || (known && !facts) ? <Empty title={here ? 'Opening the project' : 'Symbiote cannot be reached'} body={here ? '' : 'Start it with symbiote app, then this page fills in by itself.'} mood={here ? 'awake' : 'asleep'} />
          : !project ? <>{all && whole.length > 0 && <all.Projects yards={whole} size={size} />}{(waiting.length > 0 || !whole.length) && <Landing names={waiting} yards={shown} now={now} retry={retry} />}</>
          : facts && view === 'now' && (!rest || !facts.yard.lean) ? <Now facts={facts} focus={rest} size={size} />
          : facts && (facts.yard.lean || !all) ? <Opening facts={facts} now={now} here={here} retry={retry} />
          : facts && all ? <Body all={all} facts={facts} view={view} rest={rest} now={now} size={size} />
          : <Empty title={`${project} is not here`} body="Press the logo for every project Symbiote is attached to." />}
      </main>
      {facts && inside && !can_show && <Pop crumbs={[{ name: 'Opening', href: to_outside() }]} level="opening" name="Opening">{retry ? <Cut retry={retry} /> : <Empty title="Opening the whole history" body="" mood={here ? 'awake' : 'asleep'} />}</Pop>}
      {InsideView && facts && inside && can_show && <InsideView facts={facts} token={inside} now={now} />}
      {narrow && tabs && <footer class="tabs">{tabs}<Guide tab={tab} low busy={workers.length > 0} /></footer>}
    </Working.Provider>
  )
}

start()
watch()
follow()
render(<App />, document.getElementById('app')!)
