import Agent from './agent'
import Words from './words'

const ink: Record<string, string> = { '': 'var(--color-ink)', word: 'var(--color-code-word)', string: 'var(--color-code-string)', value: 'var(--color-code-value)', call: 'var(--color-code-call)', remark: 'var(--color-code-remark)' }
const edge: Record<string, string> = { turn: 'var(--color-iron)', now: 'var(--color-work)', mark: 'var(--color-bug)', cut: 'var(--color-bug)', add: 'var(--color-good-text)', good: 'var(--color-good-text)' }
const wash: Record<string, string> = { turn: 'var(--color-wash)', now: 'var(--color-work-wash)', mark: 'var(--color-bug-soft)', cut: 'var(--color-bug-soft)', add: 'var(--color-good-soft)', good: 'var(--color-good-soft)' }
const hot: Record<string, string> = { cut: 'var(--color-bug-mid)', add: 'var(--color-good-mid)' }
const note: Record<string, string> = { wrong: 'mark', right: 'add', agreed: 'add' }
const who: Record<string, string> = { wrong: 'Check', right: 'Repair', agreed: 'Review' }
const sign: Record<string, string> = { cut: '-', add: '+' }

type Bit = { text: string; kind: string; hot?: boolean }

function split(line: { text: string; bits?: Bit[] }): { deep: number; bits: Bit[] } {
  const bits = line.bits ?? [{ text: line.text, kind: '' }]
  const first = bits[0]?.text ?? ''
  const deep = first.length - first.trimStart().length
  return { deep, bits: deep ? [{ ...bits[0]!, text: first.slice(deep) }, ...bits.slice(1)] : bits }
}

export default function Code({
  says = [{ tone: 'cut', word: 'Taken out' }, { tone: 'add', word: 'Added' }],
  lines = [
    { n: null, text: 'src/server/store.ts', tone: 'file' },
    { n: 118, text: '', tone: '', bits: [{ text: 'const', kind: 'word' }, { text: ' kept = ', kind: '' }, { text: 'await', kind: 'word' }, { text: ' store.', kind: '' }, { text: 'read', kind: 'call' }, { text: '(id)', kind: '' }] },
    { n: null, text: 'Writes over a change that another tab saved in between.', tone: 'wrong' },
    { n: null, text: '', tone: 'cut', bits: [{ text: 'await', kind: 'word' }, { text: ' store.', kind: '' }, { text: 'write', kind: 'call' }, { text: '(id, body)', kind: '' }] },
    { n: 119, text: '', tone: 'add', bits: [{ text: 'await', kind: 'word' }, { text: ' store.', kind: '' }, { text: 'write', kind: 'call' }, { text: '(id, body', kind: '' }, { text: ', { after: kept.version }', kind: '', hot: true }, { text: ')', kind: '' }] },
    { n: 120, text: '', tone: '', bits: [{ text: 'log', kind: 'call' }, { text: '(', kind: '' }, { text: "'saved'", kind: 'string' }, { text: ', ', kind: '' }, { text: '1', kind: 'value' }, { text: ') ', kind: '' }, { text: '// newest wins', kind: 'remark' }] },
  ],
}: {
  says?: { tone: string; word: string }[]
  lines?: { n: number | null; text: string; tone: string; bits?: { text: string; kind: string; hot?: boolean }[] }[]
}) {
  const counted = lines.some((l) => l.n !== null || sign[l.tone])
  return (
    <div layer-name="Code" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-s)', width: '100%', minWidth: 0 }}>
      {says.length > 0 && (
        <div layer-name="Key" style={{ display: 'flex', flexWrap: 'wrap', columnGap: 'var(--spacing-l)', rowGap: 'var(--spacing-xs)' }}>
          {says.map((each, k) => (
            <span key={k} style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--spacing-s)' }}>
              <span style={{ width: 20, height: 14, flexShrink: 0, boxSizing: 'border-box', borderLeft: `4px solid ${edge[each.tone]}`, backgroundColor: wash[each.tone] }} />
              <Words kind="small" firm>{each.word}</Words>
            </span>
          ))}
        </div>
      )}
      <div layer-name="Lines" style={{ display: 'flex', flexDirection: 'column', backgroundColor: 'var(--color-paper)', border: 'var(--spacing-hair) solid var(--color-line)', paddingTop: 'var(--spacing-xs)', paddingBottom: 'var(--spacing-xs)' }}>
        {lines.map((l, k) =>
          note[l.tone] ? (
            <div key={k} layer-name="Reason" style={{ display: 'flex', alignItems: 'flex-start', gap: 32, boxSizing: 'border-box', padding: 'var(--spacing-m)' }}>
              <span style={{ display: 'flex', flexShrink: 0, paddingTop: 4 }}><Agent size={36} does={who[l.tone]!} wears={who[l.tone]!} seed={k} /></span>
              <span layer-name="Bubble" style={{ position: 'relative', display: 'block', minWidth: 0, maxWidth: '72ch', boxSizing: 'border-box', padding: '10px 14px', border: `2px solid ${edge[note[l.tone]!]}`, backgroundColor: 'var(--color-sheet)' }}>
                <span style={{ position: 'absolute', left: -8, top: 14, width: 6, height: 18, backgroundColor: edge[note[l.tone]!] }} />
                <span style={{ position: 'absolute', left: -14, top: 20, width: 6, height: 6, backgroundColor: edge[note[l.tone]!] }} />
                <Words>{l.text}</Words>
              </span>
            </div>
          ) :
          l.tone === 'file' || l.tone === 'gap' ? (
            <div key={k} style={{ display: 'flex', paddingLeft: 'var(--spacing-m)', paddingRight: 'var(--spacing-m)', paddingTop: 'var(--spacing-s)', paddingBottom: 'var(--spacing-s)' }}>
              <Words kind="small" firm={l.tone === 'file'} tone={l.tone === 'file' ? 'ink' : 'quiet'}>{l.tone === 'gap' ? 'Lines left out' : l.text}</Words>
            </div>
          ) : (
            <div key={k} data-line={l.n ?? undefined} data-tone={l.tone} style={{ display: 'flex', width: '100%', boxSizing: 'border-box', borderLeft: `4px solid ${edge[l.tone] ?? 'transparent'}`, backgroundColor: wash[l.tone] ?? 'transparent', fontFamily: 'var(--font-plate)', fontSize: 'var(--text-small)', lineHeight: 'var(--leading-body)', letterSpacing: '-0.02em' }}>
              {counted && <span style={{ width: 36, flexShrink: 0, textAlign: 'right', color: 'var(--color-quiet)' }}>{l.n === null ? '' : String(l.n)}</span>}
              {counted && <span style={{ width: 22, flexShrink: 0, textAlign: 'center', color: edge[l.tone] ? 'var(--color-ink)' : 'transparent', fontWeight: 'var(--weight-firm)' }}>{sign[l.tone] ?? ''}</span>}
              <span style={{ display: 'block', flex: '1 1 0', minWidth: 0, whiteSpace: 'pre-wrap', overflowWrap: 'anywhere', marginLeft: counted ? 0 : 'var(--spacing-m)', marginRight: 'var(--spacing-s)', paddingLeft: `${((split(l).deep + 2) * 0.68).toFixed(2)}em`, textIndent: '-1.36em', color: 'var(--color-ink)' }}>
                {split(l).bits.map((bit, n) => <span key={n} style={{ color: ink[bit.kind], backgroundColor: bit.hot ? hot[l.tone] : 'transparent', fontWeight: bit.hot ? 'var(--weight-loud)' : 'var(--weight-read)' }}>{bit.text}</span>)}
              </span>
            </div>
          ),
        )}
      </div>
    </div>
  )
}
