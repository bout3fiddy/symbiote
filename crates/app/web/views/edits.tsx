import type { Changed } from '../changes'
import { changed_in, use_changes } from '../changes'
import type { Facts } from '../facts'
import { many } from '../facts'
import { Code, Words } from '../parts'
import type { Run } from '../store'

const says = [{ tone: 'cut', word: 'Taken out' }, { tone: 'add', word: 'Added' }]
const total = (all: Changed[], of: 'added' | 'cut') => all.reduce((sum, each) => sum + each[of], 0)
const said_in = (all: Changed[]) => [total(all, 'added') ? `${many(total(all, 'added'), 'line')} added` : '', total(all, 'cut') ? `${many(total(all, 'cut'), 'line')} taken out` : ''].filter(Boolean).join(', ')

export function Changes({ facts, run, going }: { facts: Facts; run: Run; going: boolean }) {
  const text = use_changes(going && facts.going.includes(run) ? [run.id] : []).get(run.id) ?? ''
  const all = changed_in(text)
  if (!all.length) return <></>
  return (
    <section class="part">
      <div><Words kind="title">{going ? 'What it is changing' : 'What it changed'}</Words><Words kind="small" tone="quiet">{said_in(all)}</Words></div>
      <div class="fresh"><Code says={says} lines={all.flatMap(({ path, rows }) => [{ n: null, text: path, tone: 'file' }, ...rows])} /></div>
    </section>
  )
}
