// Exercise the actual tarballs in a clean project, including npm's bin shim.
import assert from 'node:assert/strict'
import { execFileSync, spawnSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = fileURLToPath(new URL('../', import.meta.url))
const out = join(root, 'target/npm')
const { wrapper, native } = JSON.parse(readFileSync(join(out, 'packages.json')))
const cwd = mkdtempSync(join(out, 'smoke-'))
const windows = process.platform === 'win32'
writeFileSync(join(cwd, 'package.json'), '{"private":true}')
execFileSync('npm', [
  'install', '--offline', '--ignore-scripts', '--no-audit', '--no-fund',
  '../' + wrapper, '../' + native,
], { cwd, stdio: 'inherit', shell: windows })

const bin = windows ? 'node_modules\\.bin\\astro-diagnostics.cmd' : './node_modules/.bin/astro-diagnostics'
function run(args, expected) {
  const result = spawnSync(bin, args, { cwd, shell: windows, encoding: 'utf8' })
  assert.ifError(result.error)
  assert.equal(result.status, expected, result.stderr + result.stdout)
  return result
}

assert.match(run(['--help'], 0).stdout, /Usage: astro-diagnostics/)
writeFileSync(join(cwd, 'astro.config.mjs'), 'export default {}')
const check = ['check', '.', '--json', '-']
const empty = JSON.parse(run(check, 0).stdout)
assert.equal(empty.schema_version, 1)
assert.deepEqual(empty.diagnostics, [])
mkdirSync(join(cwd, 'src/pages'), { recursive: true })
writeFileSync(join(cwd, 'src/pages/index.astro'), '<img alt="demo" />')
const report = JSON.parse(run(['check', '.', '--rule', 'image-missing-dimensions',
  '--fail-on', 'warning', '--json', '-'], 1).stdout)
assert.equal(report.diagnostics[0].rule, 'image-missing-dimensions')
assert.match(run(['check', '.', '--rule', 'no-such-rule'], 2).stderr, /Unknown rule/)
console.log('npm CLI passed with exit codes 0, 1 and 2')
