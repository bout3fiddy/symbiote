import type { JSX } from 'preact'
import { useLayoutEffect, useRef, useState } from 'preact/hooks'
import { Choice } from './parts'

const left_at = new Map<string, string>()

export function use_tabs(page: string, names: string[], on: boolean): { tabs: JSX.Element | null; shows: (name: string) => boolean } {
  const [, turn] = useState(0)
  const bar = useRef<HTMLDivElement>(null)
  const was = useRef('')
  const wanted = left_at.get(page) ?? ''
  const at = names.includes(wanted) ? wanted : names[0]!
  useLayoutEffect(() => {
    const own = bar.current
    if (own && was.current && was.current !== at) {
      const over = parseFloat(getComputedStyle(own).top) - own.parentElement!.getBoundingClientRect().top
      if (over > 0) scrollBy({ top: -over, behavior: 'instant' })
    }
    was.current = at
  }, [at])
  const press = (e: MouseEvent) => {
    const name = (e.target as Element).closest('a')?.getAttribute('layer-name') ?? ''
    if (!names.includes(name) || name === at) return
    left_at.set(page, name)
    turn((n) => n + 1)
  }
  return { tabs: on ? <div class="full tabbed" ref={bar} onClick={press}><Choice options={names} value={at} /></div> : null, shows: (name) => !on || name === at }
}
