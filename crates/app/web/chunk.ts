type Kept = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>
export type Way = { build: string; kept: () => Kept; reach: () => Promise<unknown>; reload: () => void }

const name = 'symbiote reloaded for'

export function is_left({ build, kept }: Pick<Way, 'build' | 'kept'>): boolean {
  try {
    return kept().getItem(name) !== build
  } catch {
    return false
  }
}

function spend({ build, kept }: Way): boolean {
  try {
    kept().setItem(name, build)
    return kept().getItem(name) === build
  } catch {
    return false
  }
}

export function restore({ kept }: Pick<Way, 'kept'>): void {
  try {
    kept().removeItem(name)
  } catch {
    return
  }
}

export async function recover(way: Way): Promise<boolean> {
  if (!is_left(way)) return false
  await way.reach()
  if (!is_left(way) || !spend(way)) return false
  way.reload()
  return true
}
