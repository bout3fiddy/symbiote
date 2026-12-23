import { readFileSync, readdirSync } from 'node:fs'
import path from 'node:path'

const web = path.resolve(import.meta.dir, '..')

export function stamp(): string {
  const files = readdirSync(web, { recursive: true, encoding: 'utf8' }).filter((name) => /\.(tsx?|css|html|json|svg|png|webmanifest)$/.test(name) && !name.startsWith('tools') && name !== 'design_components.json')
  const hash = new Bun.CryptoHasher('sha256')
  for (const name of files.sort()) hash.update(name).update(readFileSync(path.join(web, name)))
  return hash.digest('hex')
}
