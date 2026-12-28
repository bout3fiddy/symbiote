export type Spot = { x: number; y: number }

const frames = 18
const [crouch_ms, land_ms] = [110, 200]
const calm = matchMedia('(prefers-reduced-motion: reduce)')
const mix = (a: number, b: number, share: number) => a + (b - a) * share
const ease = (x: number) => (x < 0.5 ? 4 * x ** 3 : 1 - (2 - 2 * x) ** 3 / 2)

export const is_calm = () => calm.matches
export const at = ({ x, y }: Spot, squash = 0) => `translate(${x.toFixed(1)}px, ${y.toFixed(1)}px) scale(${(1 + squash * 0.25).toFixed(3)}, ${(1 - squash * 0.25).toFixed(3)})`

export function hop(body: Element, from: Spot, to: Spot, { high = 60, wait = 0, fade = '' as '' | 'in' | 'out' } = {}): Animation | null {
  if (is_calm() || !body.animate) return null
  const far = Math.hypot(to.x - from.x, to.y - from.y)
  const fly_ms = Math.min(720, 340 + far * 0.5)
  const all_ms = crouch_ms + fly_ms + land_ms
  const path: Keyframe[] = [{ offset: 0, transform: at(from) }]
  for (let k = 0; k <= frames; k += 1) {
    const share = k / frames
    const along = mix(share, ease(share), 0.6)
    const lift = high * 4 * share * (1 - share)
    const squash = k === 0 ? 0.7 : k === frames ? 0 : -0.35 * Math.sin(share * Math.PI)
    path.push({ offset: (crouch_ms + share * fly_ms) / all_ms, transform: at({ x: mix(from.x, to.x, along), y: mix(from.y, to.y, along) - lift }, squash), opacity: fade === 'in' ? Math.min(1, share * 4) : fade === 'out' ? Math.min(1, (1 - share) * 3) : 1 })
  }
  path[0]!.opacity = fade === 'in' ? 0 : 1
  path.push({ offset: (crouch_ms + fly_ms + land_ms * 0.45) / all_ms, transform: at(to, 1), opacity: fade === 'out' ? 0 : 1 }, { offset: 1, transform: at(to), opacity: fade === 'out' ? 0 : 1 })
  const side = Math.sign(Math.round(to.x - from.x))
  body.querySelector('[layer-name="Eyes"]')?.animate([{ transform: `translateX(${side * 19}%)` }, { transform: `translateX(${side * 19}%)`, offset: 0.8 }, { transform: 'none' }], { duration: all_ms, delay: wait })
  return body.animate(path, { duration: all_ms, delay: wait, fill: 'backwards' })
}

const reach = 260
let asked = 0
let rest: ReturnType<typeof setTimeout> | undefined

function look(x: number, y: number): void {
  asked = 0
  for (const agent of document.querySelectorAll<HTMLElement>('[layer-name="Agent"]')) {
    const box = agent.getBoundingClientRect()
    const [across, down] = [x - box.left - box.width / 2, y - box.top - box.height / 2]
    const far = Math.max(reach, Math.hypot(across, down))
    agent.style.setProperty('--look', `${((across / far) * 22).toFixed(0)}% ${((down / far) * 45).toFixed(0)}%`)
  }
}

const settle = () => document.querySelectorAll<HTMLElement>('[layer-name="Agent"]').forEach((agent) => agent.style.removeProperty('--look'))

export function watch(): void {
  const see = ({ clientX, clientY }: PointerEvent) => {
    if (is_calm()) return
    asked ||= requestAnimationFrame(() => look(clientX, clientY))
    clearTimeout(rest)
    rest = setTimeout(settle, 1600)
  }
  addEventListener('pointermove', see, { passive: true })
  addEventListener('pointerdown', see, { passive: true })
}
