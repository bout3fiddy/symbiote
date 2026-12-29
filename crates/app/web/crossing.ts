import type { RefObject } from 'preact'
import { useLayoutEffect, useRef } from 'preact/hooks'
import type { Spot } from './hop'
import { hop, is_calm } from './hop'

type Seen = { node: HTMLElement; spot: Spot; stop: number }

const hops_most = 14
const away = 70
const rest: Spot = { x: 0, y: 0 }
const less = (a: Spot, b: Spot): Spot => ({ x: a.x - b.x, y: a.y - b.y })

function read(root: HTMLElement): Map<string, Seen> {
  const seen = new Map<string, Seen>()
  root.querySelectorAll<HTMLElement>(':scope > li').forEach((stop, k) => {
    for (const node of stop.querySelectorAll<HTMLElement>('[data-rider]')) seen.set(node.dataset.rider!, { node, stop: k, spot: { x: stop.offsetLeft + node.offsetLeft, y: stop.offsetTop + node.offsetTop } })
  })
  return seen
}

function middle(root: HTMLElement, stop: number, part: string): Spot | null {
  const own = root.querySelectorAll<HTMLElement>(':scope > li')[stop]
  const inside = own?.querySelector<HTMLElement>(part)
  return inside ? { x: own!.offsetLeft + inside.offsetLeft + inside.offsetWidth / 2, y: own!.offsetTop + inside.offsetTop + 14 } : null
}

function leave(root: HTMLElement, over: HTMLElement, { node, spot, stop }: Seen): void {
  const to = middle(root, stop, '.platform')
  if (!to) return
  const ghost = node.cloneNode(true) as HTMLElement
  over.append(ghost)
  const going = hop(ghost, spot, to, { high: 34, fade: 'out' })
  if (going) going.onfinish = () => ghost.remove()
  else ghost.remove()
}

export function use_crossings(own: RefObject<HTMLElement>, over: RefObject<HTMLElement>): void {
  const before = useRef<Map<string, Seen> | null>(null)
  useLayoutEffect(() => {
    const root = own.current!
    const [old, seen] = [before.current, read(root)]
    before.current = seen
    if (!old || is_calm() || document.hidden) return
    let left = hops_most
    for (const [id, { node, spot, stop }] of seen) {
      const last = old.get(id)
      if (last?.stop === stop) {
        const { x, y } = less(last.spot, spot)
        if (x || y) node.animate([{ transform: `translate(${x}px, ${y}px)` }, { transform: 'none' }], { duration: 320, easing: 'ease-out' })
      } else if (left > 0) {
        left -= 1
        const from = last?.spot ?? middle(root, stop - 1, '.stop') ?? { x: spot.x - away, y: spot.y }
        hop(node, less(from, spot), rest, { high: 34, fade: last ? '' : 'in' })
      }
    }
    const gone = [...old].filter(([id]) => !seen.has(id)).slice(0, hops_most)
    for (const [, each] of gone) leave(root, over.current!, each)
  })
}
