import Area from './area'

type File = { id: string; name: string; size: number; state: string; stage: string }

function sample(name: string, count: number, busy: number): File[] {
  return Array.from({ length: count }, (_, k) => {
    const spin = (k * 17 + name.length * 5) % 23
    const stage = k === busy ? 'Test' : ''
    return { id: `${name}-${k}`, name: `${name.toLowerCase()}_${k}.ts`, size: 900 / (k + 2) + ((k * 7919) % 60), state: stage ? 'working' : spin < 11 ? 'bare' : spin === 14 ? 'open' : 'checked', stage }
  })
}

export default function Diagram({
  wide = 760,
  tall = 460,
  areas = [
    { name: 'Chat', bugs: 3, files: sample('Chat', 60, 5), x: 0, y: 0, w: 440, h: 190 },
    { name: 'Preview', bugs: 1, files: sample('Preview', 26, -1), x: 466, y: 0, w: 294, h: 190 },
    { name: 'Server', bugs: 3, files: sample('Server', 74, 3), x: 0, y: 248, w: 760, h: 212 },
  ],
  pipes = [
    { d: 'M220 190V240', width: 8, tone: 'pipe' },
    { d: 'M613 190V240', width: 4, tone: 'pipe' },
    { d: 'M466 95H448', width: 3, tone: 'pipe' },
  ],
  heads = ['M211 234H229L220 245Z', 'M606 236H620L613 245Z', 'M449 88V102L441 95Z'],
  chosen = '',
  lit = [],
}: {
  wide?: number
  tall?: number
  areas?: { name: string; bugs: number; files: { id: string; name: string; size: number; state: string; stage: string }[]; x: number; y: number; w: number; h: number }[]
  pipes?: { d: string; width: number; tone: string }[]
  heads?: string[]
  chosen?: string
  lit?: string[]
}) {
  return (
    <div layer-name="Diagram" style={{ display: 'flex', position: 'relative', width: wide, height: tall, flexShrink: 0 }}>
      <svg layer-name="Arrows" width={wide} height={tall} viewBox={`0 0 ${wide} ${tall}`} style={{ position: 'absolute', top: 0, left: 0, overflow: 'visible', opacity: lit.length ? 0.24 : 1 }}>
        {pipes.map((p, k) => <path key={k} d={p.d} style={{ fill: 'none', stroke: p.tone === 'gap' ? 'var(--color-paper)' : 'var(--color-pipe)', strokeWidth: p.width, strokeLinejoin: 'miter' }} />)}
        <path layer-name="Heads" d={heads.join('')} style={{ fill: 'var(--color-pipe)' }} />
      </svg>
      {areas.map((a) => (
        <div key={a.name} layer-name={a.name} style={{ display: 'flex', position: 'absolute', left: a.x, top: a.y }}>
          <Area name={a.name} bugs={a.bugs} files={a.files} wide={a.w} tall={a.h} chosen={chosen} lit={lit} />
        </div>
      ))}
    </div>
  )
}
