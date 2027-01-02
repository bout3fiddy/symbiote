type Kept = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>
export type Way = { build: string; kept: () => Kept; reach: (cut: AbortController) => Promise<unknown>; reload: () => void }

const name_of = (build: string) => `symbiote reloaded for ${build}`
let pending: AbortController | undefined

export function halt(): void {
  pending?.abort()
  pending = undefined
}

export function is_left({ build, kept }: Pick<Way, 'build' | 'kept'>): boolean {
  try {
    return kept().getItem(name_of(build)) === null
  } catch {
    return false
  }
}

function spend({ build, kept }: Way): boolean {
  try {
    kept().setItem(name_of(build), 'once')
    return kept().getItem(name_of(build)) === 'once'
  } catch {
    return false
  }
}

export function restore({ build, kept }: Pick<Way, 'build' | 'kept'>): void {
  halt()
  try {
    kept().removeItem(name_of(build))
  } catch {
    return
  }
}

export async function recover(way: Way): Promise<boolean> {
  halt()
  if (!is_left(way)) return false
  const own = new AbortController()
  pending = own
  try {
    await way.reach(own)
  } catch (error) {
    if (pending !== own) return false
    throw error
  }
  if (pending !== own || !is_left(way) || !spend(way)) return false
  way.reload()
  return true
}
