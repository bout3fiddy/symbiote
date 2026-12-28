import Agent from './agent'
import Band from './band'
import Tally from './tally'

export default function Stage({
  name = 'Fix',
  means = 'Write the change',
  count = 2,
  follows = false,
}: {
  name?: string
  means?: string
  count?: number
  follows?: boolean
}) {
  const on = count > 0
  const inside = <Tally value={String(count)} name={name} note={means} line={!follows ? 'none' : on ? 'soft' : 'plain'} light={on} />
  return (
    <div layer-name="Stage" style={{ display: 'flex', flexDirection: 'column', flex: '1 1 0', minWidth: 0, height: 212 }}>
      {on ? <Band tone="work" pad={false}>{[<div key="a" style={{ display: 'flex', position: 'relative', height: 140 }}>{inside}<span layer-name="Face" style={{ display: 'block', position: 'absolute', top: 32, right: count > 9 ? 11 : 22 }}><Agent size={count > 9 ? 26 : 38} mood="inside" does={name} seed={name.length + count} /></span></div>]}</Band> : <div style={{ display: 'flex', height: 140 }}>{inside}</div>}
    </div>
  )
}
