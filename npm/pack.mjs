// Stage a wrapper and a native package. No registry access or install scripts.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { chmodSync, copyFileSync, mkdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = fileURLToPath(new URL('../', import.meta.url))
const out = join(root, 'target/npm')
const metadata = JSON.parse(execFileSync('cargo', [
  'metadata', '--locked', '--offline', '--no-deps', '--format-version', '1',
], { cwd: root, encoding: 'utf8' }))
const { version, license, repository, description } =
  metadata.packages.find(p => p.name === 'astro-diagnostics-cli')
const common = { version, license, repository, description }
const name = 'astro-diagnostics'
const targets = ['darwin-arm64', 'darwin-x64', 'linux-x64-gnu', 'linux-arm64-gnu', 'win32-x64-msvc']
const target = targets.find(t => t.startsWith(`${process.platform}-${process.arch}`))
assert.ok(target, 'No package for this platform')
if (process.argv[2]) assert.equal(target, process.argv[2], 'Unexpected runner architecture')
const binary = process.platform === 'win32' ? name + '.exe' : name
const optionalDependencies = Object.fromEntries(targets.map(t => [name + '-' + t, version]))

function pack(manifest, entry, source) {
  const dir = join(out, manifest.name)
  mkdirSync(join(dir, 'bin'), { recursive: true })
  copyFileSync(join(root, 'LICENSE'), join(dir, 'LICENSE'))
  copyFileSync(source, join(dir, entry))
  chmodSync(join(dir, entry), 0o755)
  const pkg = { ...common, ...manifest, files: [entry] }
  writeFileSync(join(dir, 'package.json'), JSON.stringify(pkg, null, 2) + '\n')
  const [result] = JSON.parse(execFileSync('npm', [
    'pack', '--offline', '--ignore-scripts', '--json', '--pack-destination', '..',
  ], { cwd: dir, encoding: 'utf8', shell: process.platform === 'win32' }))
  return result.filename
}

mkdirSync(out, { recursive: true })

// A standalone download for users without Node or Rust.
execFileSync('tar', ['-czf', join(out, name + '-' + target + '.tar.gz'),
  '-C', join(metadata.target_directory, 'release'), binary, '-C', root, 'LICENSE'])

const native = pack({
  name: name + '-' + target, os: [process.platform], cpu: [process.arch],
  ...(process.platform === 'linux' && { libc: ['glibc'] }),
}, 'bin/' + binary, join(metadata.target_directory, 'release', binary))

const wrapper = pack({
  name, bin: { [name]: 'cli.cjs' }, engines: { node: '>=18' }, optionalDependencies,
}, 'cli.cjs', join(root, 'npm/cli.cjs'))

writeFileSync(join(out, 'packages.json'), JSON.stringify({ native, wrapper, target }))
console.log(wrapper, native)
