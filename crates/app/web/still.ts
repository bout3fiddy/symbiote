type Placed = { path: string; area: string; lines: number }
type Kept = { from_ms: number; of: Map<string, { area: string; size: number }> }

const hold_ms = 12 * 3_600_000
const known_least = 0.6
const size_least = 16
const kept = new Map<string, Kept>()
const plans = new Map<string, unknown>()

const fresh = (files: Placed[]): Kept => ({ from_ms: Date.now(), of: new Map(files.map(({ path, area, lines }) => [path, { area, size: Math.max(size_least, lines) }])) })

export function still<T extends Placed>(project: string, files: T[]): T[] {
  const old = kept.get(project)
  const known = files.filter(({ path }) => old?.of.has(path)).length
  if (!files.length) return files
  if (!old || Date.now() - old.from_ms > hold_ms || known < known_least * files.length) {
    kept.set(project, fresh(files))
    for (const key of plans.keys()) if (key.startsWith(`${project}\n`)) plans.delete(key)
    return files
  }
  const votes = new Map<string, Map<string, number>>()
  for (const { path, area } of files) {
    const before = old.of.get(path)?.area
    if (!before) continue
    const own = votes.get(area) ?? new Map<string, number>()
    votes.set(area, own.set(before, (own.get(before) ?? 0) + 1))
  }
  const heir = new Map([...votes].map(([area, own]) => [area, [...own].sort((a, b) => b[1] - a[1])[0]![0]]))
  const first = old.of.values().next().value!.area
  for (const { path, area, lines } of files) if (!old.of.has(path)) old.of.set(path, { area: heir.get(area) ?? first, size: Math.max(size_least, lines) })
  return files.map((file) => ({ ...file, area: old.of.get(file.path)!.area }))
}

export const size_in = (project: string, { path, lines }: { path: string; lines: number }) => kept.get(project)?.of.get(path)?.size ?? Math.max(size_least, lines)

export function planned<T>(project: string, key: string, make: () => T): T {
  const own = `${project}\n${key}`
  if (!plans.has(own)) plans.set(own, make())
  return plans.get(own) as T
}
