#!/usr/bin/env node
const { spawnSync } = require('node:child_process')
const { name, optionalDependencies } = require('./package.json')

const platform = `${process.platform}-${process.arch}`
const suffix = { linux: '-gnu', win32: '-msvc' }[process.platform] ?? ''
const pkg = `${name}-${platform}${suffix}`
const executable = process.platform === 'win32' ? name + '.exe' : name

function run() {
  if (!Object.hasOwn(optionalDependencies, pkg)) {
    console.error(`${name} has no binary for ${platform}.`)
    return 2
  }
  let binary
  try {
    binary = require.resolve(`${pkg}/bin/${executable}`)
  } catch {
    console.error(`Missing ${pkg}. Install optional dependencies for this platform. Linux requires glibc.`)
    return 2
  }
  const child = spawnSync(binary, process.argv.slice(2), { stdio: 'inherit' })
  if (child.error) console.error(child.error.message)
  if (child.signal) process.kill(process.pid, child.signal)
  return child.status ?? 2
}

process.exitCode = run()
