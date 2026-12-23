import { useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks'
import type { Sky } from './chart'
import { Chart } from './parts'

export function SkyOf({ make, on, chosen, choose }: { make: (wide: number) => Sky; on: unknown[]; chosen: string; choose: (node: Sky['nodes'][number] | undefined) => void }) {
  const box = useRef<HTMLDivElement>(null)
  const [wide, measure] = useState(0)
  useLayoutEffect(() => {
    const read = () => measure(Math.round(box.current?.clientWidth ?? 0))
    const watch = new ResizeObserver(read)
    watch.observe(box.current!)
    read()
    return () => watch.disconnect()
  }, [])
  const sky = useMemo(() => (wide > 0 ? make(wide) : null), [wide, ...on])
  const pick = (e: MouseEvent) => {
    if (!sky) return
    const at = box.current!.getBoundingClientRect()
    const [x, y] = [e.clientX - at.left, e.clientY - at.top]
    const near = sky.nodes.map((n) => ({ n, far: Math.max(0, Math.hypot(n.x - x, n.y - y) - n.size) })).sort((a, b) => a.far - b.far)[0]
    choose(near && near.far < 40 ? near.n : undefined)
  }
  return <div class="sky" ref={box} onClick={pick}>{sky && <Chart {...sky} chosen={chosen} />}</div>
}
