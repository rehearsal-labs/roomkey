#!/usr/bin/env node
'use strict'

const { spawnSync } = require('node:child_process')
const { join } = require('node:path')

const platform = process.platform + '-' + process.arch
const binary = join(__dirname, 'bin', platform, 'roomkey')
const result = spawnSync(binary, process.argv.slice(2), { stdio: 'inherit' })
if (result.error) {
  console.error('Roomkey could not start the binary for ' + platform + '. Check the package or install from source.')
  process.exitCode = 1
} else {
  process.exitCode = result.status ?? 1
}
