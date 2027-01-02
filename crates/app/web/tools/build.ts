import { cpSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { stamp } from './stamp'

const web = path.resolve(import.meta.dir, '..')
const dist = path.resolve(web, '../dist')
const kit = path.resolve(web, '../../../target/web/node_modules')
const tokens = (JSON.parse(readFileSync(path.join(web, 'tokens.json'), 'utf8')) as { tokens: string[][] }).tokens
const root = `:root{${tokens.map(([, name, value]) => `${name}:${value}`).join(';')}}\n`

const made = await Bun.build({ entrypoints: [path.join(web, 'app.tsx')], target: 'browser', minify: true, splitting: true, define: { 'process.env.NODE_ENV': '"production"' } })
if (!made.success) throw new Error(made.logs.join('\n'))
const style = await Bun.build({ entrypoints: [path.join(web, 'app.css')], minify: true, external: ['*.woff2'] })
if (!style.success) throw new Error(style.logs.join('\n'))

mkdirSync(dist, { recursive: true })
const pack = (name: string, text: string) => {
  const bytes = Bun.gzipSync(Buffer.from(text), { level: 9 })
  bytes.set([0, 0, 0, 0], 4)
  bytes[9] = 255
  writeFileSync(path.join(dist, `${name}.gz`), bytes)
  console.log(name, bytes.length)
}
const parts = [...made.outputs].sort((a, b) => Number(a.kind === 'entry-point') - Number(b.kind === 'entry-point'))
if (parts.length !== 3) throw new Error(`The app has ${parts.length} scripts, not 3`)
const texts = await Promise.all(parts.map((part) => part.text()))
const shared = texts.findIndex((text) => !/from"\.\/chunk/.test(text))
const version = new Bun.CryptoHasher('sha256').update(texts.join('\n')).digest('hex').slice(0, 16)
const names = parts.map((_, k) => (k === 2 ? 'app.js' : k === shared ? 'shared.js' : 'rest.js'))
const linked = (text: string) => parts.reduce((all, part, k) => all.replaceAll(`"./${path.basename(part.path)}"`, `"/${names[k]}?v=${version}"`), text)
const sheet = root + (await style.outputs[0]!.text())
const page = readFileSync(path.join(web, 'index.html'), 'utf8')
const inline = `'sha256-${new Bun.CryptoHasher('sha256').update(page.match(/<script>(.*)<\/script>/)![1]!).digest('base64')}'`
if (!readFileSync(path.join(web, '../src/http.rs'), 'utf8').includes(inline)) throw new Error(`SCRIPTS in http.rs has to allow ${inline}`)
names.forEach((name, k) => pack(name, linked(texts[k]!)))
pack('index.html', page.replace('/shared.js', `/shared.js?v=${version}`).replace('/app.js', `/app.js?v=${version}`).replace('<style></style>', () => `<style>${sheet}</style>`))
cpSync(path.join(kit, '@fontsource-variable/martian-mono/files/martian-mono-latin-wght-normal.woff2'), path.join(dist, 'plate.woff2'))
cpSync(path.join(kit, '@fontsource-variable/archivo/files/archivo-latin-wght-normal.woff2'), path.join(dist, 'read.woff2'))
for (const [from, name] of [['@fontsource-variable/archivo', 'archivo'], ['@fontsource-variable/martian-mono', 'martian-mono'], ['preact', 'preact']])
  cpSync(path.join(kit, from!, 'LICENSE'), path.join(dist, `${name}-license.txt`))
for (const name of ['icon.svg', 'icon.png', 'app.webmanifest']) cpSync(path.join(web, 'icons', name), path.join(dist, name))
writeFileSync(path.join(dist, 'version'), version)
writeFileSync(path.join(dist, 'stamp'), stamp())
