import Code from './code'
import Words from './words'

export default function Prose({
  kind = 'body',
  tone = 'ink',
  blocks = [
    { kind: 'said', text: 'The upload checks only the size, so `store.write` can put an **older** picture over a newer one.', mark: '', lines: [] },
    { kind: 'item', text: 'Two uploads of the same size start together', mark: '1.', lines: [] },
    { kind: 'item', text: 'The older one ends last and wins in http_blob.ts:118', mark: '2.', lines: [] },
  ],
}: {
  kind?: 'small' | 'body'
  tone?: 'ink' | 'quiet'
  blocks?: { kind: string; text: string; mark: string; lines: { n: number | null; text: string; tone: string; bits?: { text: string; kind: string; hot?: boolean }[] }[] }[]
}) {
  return (
    <div layer-name="Prose" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-s)', width: '100%', minWidth: 0 }}>
      {blocks.map((each, k) =>
        each.kind === 'code' ? <Code key={k} says={[]} lines={each.lines} /> : each.kind === 'item' ? (
          <div key={k} style={{ display: 'flex', gap: 'var(--spacing-s)' }}>
            <div style={{ display: 'flex', justifyContent: 'flex-end', alignItems: 'center', width: 20, height: kind === 'small' ? 'var(--leading-small)' : 'var(--leading-body)', flexShrink: 0 }}>
              {each.mark ? <Words kind={kind} tone={tone}>{each.mark}</Words> : <div style={{ width: 5, height: 5, backgroundColor: 'var(--color-iron)' }} />}
            </div>
            <Words kind={kind} tone={tone}>{each.text}</Words>
          </div>
        ) : <Words key={k} kind={kind} tone={each.kind === 'head' ? 'ink' : tone} firm={each.kind === 'head'}>{each.text}</Words>,
      )}
    </div>
  )
}
