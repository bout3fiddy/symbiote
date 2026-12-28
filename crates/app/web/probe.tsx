import type { ComponentChildren } from 'preact'
import { useState } from 'preact/hooks'

export function Probe({ count, children }: { count: number; children: (at: number) => ComponentChildren }) {
  const [at, move] = useState(-1)
  const read = (event: PointerEvent) => {
    const plot = (event.currentTarget as HTMLElement).querySelector('[layer-name="Plot"]')
    if (!plot || count < 1) return
    const box = plot.getBoundingClientRect()
    if (event.clientX < box.left) return move(-1)
    const share = (event.clientX - box.left) / Math.max(1, box.width)
    const cells = [...plot.children].map((cell) => cell.getBoundingClientRect())
    const near = cells.length > 1 || count === 1 ? cells.findLastIndex((cell) => cell.left <= event.clientX) : Math.round(share * (count - 1))
    move(Math.max(0, Math.min(count - 1, near)))
  }
  return (
    <div class="probe" onPointerMove={read} onPointerDown={read} onPointerLeave={() => move(-1)}>
      {children(at)}
    </div>
  )
}
