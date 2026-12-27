const paint = { ink: 'var(--color-ink)', quiet: 'var(--color-quiet)', bug: 'var(--color-bug-text)', good: 'var(--color-good-text)', work: 'var(--color-work)', light: 'var(--color-sheet)' }
const sizes = { small: 'var(--text-small)', body: 'var(--text-body)', title: 'var(--text-title)', figure: 'var(--text-figure)', hero: 'var(--text-hero)', vast: 'var(--text-vast)' }
const leads = { small: 'var(--leading-small)', body: 'var(--leading-body)', title: 'var(--leading-title)', figure: 'var(--leading-figure)', hero: 'var(--leading-hero)', vast: 'var(--leading-vast)' }
const codes = { small: '12px', body: '13px', title: '17px', figure: 'var(--text-figure)', hero: 'var(--text-hero)', vast: 'var(--text-vast)' }

const marked = /`([^`\n]+)`|\*\*(\S(?:[^*\n]*\S)?)\*\*|(?<![\w*])\*([^\s*](?:[^*\n]*[^\s*])?)\*(?![\w*])|\[([^\]\n]+)\]\([^\s()]+\)|(?<![\w$./@-])((?:[\w.@~-]*\/)+[\w.@-]+\.[a-z]\w{0,4}(?::\d+(?:[-–,]\d+)*)?|(?![A-Z][a-z]+\.js\b)[\w-]{2,}(?:\.[\w-]+)*\.(?:tsx?|jsx?|mjs|json|css|html|md|py|rs|go|zig|sh|sql|toml|ya?ml|swift)(?::\d+(?:[-–,]\d+)*)?|__\w+__|(?:[A-Za-z_]\w*::)+[A-Za-z_]\w*(?:\([\w$., ]*\))?|[A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)*\(\)|[A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)+\([\w$., ]*\)(?:\.\w+)*|(?:[A-Za-z_$][\w$]*\.)*(?:_*[a-z][a-z\d]*(?:_[a-z\d]+)+|[A-Z][A-Z\d]*(?:_[A-Z\d]+)+|[a-z][a-z\d]+(?:[A-Z][a-z\d]*)+)(?:\.[A-Za-z_$][\w$]*)*(?:\([\w$., ]*\))?|this(?:\.\w+)+|[A-Za-z]\w{2,}\.[a-z]\w{2,})(?![\w$/])/g

function pieces(text: string): { text: string; kind: 'code' | 'firm' | 'lean' | 'said' }[] {
  const out: { text: string; kind: 'code' | 'firm' | 'lean' | 'said' }[] = []
  let at = 0
  for (const found of text.matchAll(marked)) {
    const code = found[1] ?? found[5]
    if (found[5] === text) break
    if (found.index > at) out.push({ text: text.slice(at, found.index), kind: 'said' })
    out.push({ text: code ?? found[2] ?? found[3] ?? found[4] ?? '', kind: code !== undefined ? 'code' : found[2] !== undefined ? 'firm' : found[3] !== undefined ? 'lean' : 'said' })
    at = found.index + found[0].length
  }
  if (at < text.length) out.push({ text: text.slice(at), kind: 'said' })
  return out
}

export default function Words({
  kind = 'body',
  tone = 'ink',
  firm = false,
  cut = false,
  children = 'Words on the page, with `code` in the face of code',
}: {
  kind?: 'small' | 'body' | 'title' | 'figure' | 'hero' | 'vast'
  tone?: 'ink' | 'quiet' | 'bug' | 'good' | 'work' | 'light'
  firm?: boolean
  cut?: boolean
  children?: string
}) {
  const large = ['figure', 'hero', 'vast'].includes(kind)
  const heavy = firm || kind === 'title'
  return (
    <span
      layer-name="Words"
      style={{
        color: paint[tone],
        fontFamily: large ? 'var(--font-plate)' : 'var(--font-read)',
        fontSize: sizes[kind],
        lineHeight: leads[kind],
        fontWeight: large ? 'var(--weight-loud)' : heavy ? 'var(--weight-firm)' : 'var(--weight-read)',
        letterSpacing: large ? '-0.03em' : 'normal',
        fontVariantNumeric: 'tabular-nums',
        minWidth: 0,
        overflow: cut ? 'hidden' : 'visible',
        textOverflow: 'ellipsis',
        whiteSpace: cut ? 'nowrap' : 'normal',
        overflowWrap: 'break-word',
      }}
    >
      {pieces(children).map((each, k) =>
        each.kind === 'said' || (large && each.kind === 'code') ? each.text : (
          <span
            key={k}
            style={each.kind === 'code'
              ? { fontFamily: 'var(--font-plate)', fontSize: codes[kind], fontWeight: heavy ? 'var(--weight-firm)' : 'var(--weight-read)', letterSpacing: '-0.04em', color: tone === 'quiet' ? 'var(--color-ink)' : paint[tone] }
              : { fontWeight: each.kind === 'firm' ? 'var(--weight-firm)' : 'inherit', fontStyle: each.kind === 'lean' ? 'italic' : 'normal' }}
          >
            {each.text}
          </span>
        ),
      )}
    </span>
  )
}
