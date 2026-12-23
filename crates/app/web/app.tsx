import { render } from 'preact'
import { flushSync } from 'preact/compat'
import { useEffect, useMemo, useState } from 'preact/hooks'
import { facts_of } from './facts'
import { Empty, Mark, State, Tabs } from './parts'
import { start, useYard } from './store'
import { Bugs, BugView } from './views/bugs'
import { CodeView } from './views/code'
import { FileView } from './views/file'
import { Now } from './views/now'
import { Performance } from './views/performance'
import { RunView } from './views/run'

type Tab = 'Now' | 'Code' | 'Bugs' | 'Performance'

const tab_of: Record<string, Tab> = { now: 'Now', code: 'Code', file: 'Code', bugs: 'Bugs', bug: 'Bugs', run: 'Now', performance: 'Performance' }

function read(): [string, string] {
  const [, view = 'now', rest = ''] = location.hash.split('/')
  try {
    return [view || 'now', decodeURIComponent(rest)]
  } catch {
    return ['now', '']
  }
}

const calm = matchMedia('(prefers-reduced-motion: reduce)')

function useRoute(): [string, string] {
  const [at, go] = useState(read)
  useEffect(() => {
    let last = read()
    const spots = new Map<string, number>()
    let hash = location.hash
    const turn = () => {
      spots.set(hash, scrollY)
      hash = location.hash
      const next = read()
      const change = () => {
        flushSync(() => go(next))
        if (next[0] !== last[0] || next[0] !== 'now') scrollTo(0, spots.get(hash) ?? 0)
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

function App() {
  const { yard, here } = useYard()
  const [view, rest] = useRoute()
  const size = useSize()
  const narrow = size < 700
  const facts = useMemo(() => (yard ? facts_of(yard) : null), [yard])
  const now = Date.now() + (yard?.ahead_ms ?? 0)
  const tab = tab_of[view] ?? 'Now'
  useEffect(() => {
    document.title = yard ? `${yard.project}, Symbiote` : 'Symbiote'
  }, [yard?.project])
  return (
    <>
      <header class="top">
        <a class="plain" href="#/now" aria-label="Symbiote"><Mark height={32} working={(facts?.going.length ?? 0) > 0} /></a>
        {!narrow && <Tabs place="top" view={tab} />}
        <span class="state"><State kind={!here ? 'open' : facts?.going.length ? 'working' : 'quiet'} word={!here ? 'Not connected' : facts?.going.length ? 'Working' : 'Waiting'} /></span>
      </header>
      <main>
        {!facts ? <Empty title={here ? 'Opening the project' : 'Symbiote cannot be reached'} body={here ? 'Reading every run so far.' : 'Start it with symbiote app, then this page fills in by itself.'} />
          : view === 'code' ? <CodeView facts={facts} area={rest} key={rest} />
          : view === 'file' ? <FileView facts={facts} path={rest} now={now} key={rest} />
          : view === 'bugs' ? <Bugs facts={facts} kind={rest} now={now} key={rest} />
          : view === 'bug' ? <BugView facts={facts} id={Number(rest)} now={now} key={rest} />
          : view === 'run' ? <RunView facts={facts} id={Number(rest)} key={rest} />
          : view === 'performance' ? <Performance facts={facts} now={now} />
          : <Now facts={facts} focus={rest} size={size} />}
      </main>
      {narrow && <footer class="tabs"><Tabs view={tab} /></footer>}
    </>
  )
}

start()
render(<App />, document.getElementById('app')!)
