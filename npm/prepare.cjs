'use strict'

const fs = require('node:fs')
const { join } = require('node:path')
const { execFileSync } = require('node:child_process')
const { version } = require('../package.json')
const here = process.platform + '-' + process.arch
const bin = platform => join(__dirname, 'bin', platform, 'roomkey')

if (process.argv.includes('--verify')) {
  for (const platform of ['darwin-arm64', 'darwin-x64', 'linux-arm64', 'linux-x64']) {
    if (!fs.lstatSync(bin(platform)).isFile()) throw Error('Missing native binary for ' + platform)
    fs.accessSync(bin(platform), fs.constants.X_OK)
  }
} else {
  const home = require('node:os').homedir()
  const flags = [
    '--remap-path-prefix=' + process.cwd() + '=/build',
    '--remap-path-prefix=' + home + '=/home/builder'
  ]
  execFileSync('cargo', ['build', '--locked', '--release'], {
    env: { ...process.env, CARGO_ENCODED_RUSTFLAGS: flags.join('\x1f') },
    stdio: 'inherit'
  })
  fs.mkdirSync(join(__dirname, 'bin', here), { recursive: true })
  fs.copyFileSync(join(__dirname, '../target/release/roomkey'), bin(here))
  if (fs.readFileSync(bin(here)).includes(Buffer.from(home + '/'))) {
    throw Error('Found a local home path in the binary. Check the build flags.')
  }
  fs.chmodSync(bin(here), 0o755)
}
if (execFileSync(bin(here), ['--version'], { encoding: 'utf8' }).trim() !== 'roomkey ' + version) {
  throw Error('The native executable and npm package versions differ.')
}
