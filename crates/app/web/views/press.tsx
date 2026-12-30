const drawn = { play: 'M3 1L14 8L3 15Z', pause: 'M2 1h4v14H2zM10 1h4v14h-4z', close: 'M3 1L8 6L13 1L15 3L10 8L15 13L13 15L8 10L3 15L1 13L6 8L1 3Z', now: 'M2 1L11 8L2 15ZM12 1h3v14h-3z' }

export function Press({ icon, says, off = false, press }: { icon: keyof typeof drawn; says: string; off?: boolean; press: () => void }) {
  return <button class="press" onClick={press} disabled={off} aria-label={says} title={says}><svg width="18" height="18" viewBox="0 0 16 16" aria-hidden="true"><path d={drawn[icon]} fill="currentColor" /></svg></button>
}
