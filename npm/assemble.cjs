'use strict'

const assert = require('node:assert/strict')
const { execFileSync } = require('node:child_process')
const { createHash } = require('node:crypto')
const fs = require('node:fs')
const { version } = require('../package.json')
const targets = ['darwin-arm64', 'darwin-x64', 'linux-arm64', 'linux-x64']
const run = (cmd, ...args) => execFileSync(cmd, args, { encoding: 'utf8' }).trim()
const base = 'https://github.com/rehearsal-labs/roomkey'
const assets = base + '/releases/download/v' + version
assert.match(version, /^\d+\.\d+\.\d+$/)
const packages = JSON.parse(run('cargo', 'metadata', '--locked', '--no-deps', '--format-version=1')).packages
assert.equal(packages.length, 1)
assert.equal(packages[0].version, version)
assert.equal(packages[0].name, 'roomkey')

function binary(target) {
  const archive = 'roomkey-' + target + '.tar.gz'
  const file = 'dist/' + archive
  assert.equal(run('tar', '-tzf', file), 'roomkey')
  const dir = 'npm/bin/' + target
  fs.mkdirSync(dir, { recursive: true })
  const bytes = execFileSync('tar', ['-xOzf', file, 'roomkey'], { maxBuffer: 32 * 1024 * 1024 })
  const mac = target.startsWith('darwin')
  const arm = target.endsWith('arm64')
  assert.equal(bytes.readUInt32LE(0), mac ? 0xfeedfacf : 0x464c457f)
  assert.equal(mac ? bytes.readUInt32LE(4) : bytes.readUInt16LE(18),
    mac ? (arm ? 0x100000c : 0x1000007) : (arm ? 183 : 62))
  assert(!bytes.includes('/Users/') && !bytes.includes('/home/runner/'), 'Local path in ' + target)
  fs.writeFileSync(dir + '/roomkey', bytes, { mode: 0o755 })
  const hash = createHash('sha256').update(fs.readFileSync(file)).digest('hex')
  return 'url "' + assets + '/' + archive + '"\n      sha256 "' + hash + '"'
}

const [apple, intel, arm, amd] = targets.map(binary)
fs.writeFileSync('dist/roomkey.rb', `class Roomkey < Formula
  desc "Automatic workspace management for AI coding agents"
  homepage "${base}"
  version "${version}"
  license "Apache-2.0"

  on_macos do
    on_arm do
      ${apple}
    end
    on_intel do
      ${intel}
    end
  end

  on_linux do
    on_arm do
      ${arm}
    end
    on_intel do
      ${amd}
    end
  end

  def install
    bin.install "roomkey"
  end

  test do
    assert_match "roomkey #{version}", shell_output("#{bin}/roomkey --version")
    mkdir "project" do
      system "git", "init", "-q", "-b", "main"
      system "git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
             "commit", "--no-gpg-sign", "--allow-empty", "-qm", "Initial commit"
      system bin/"roomkey", "init"
      assert_match "No temporary workspaces", shell_output("#{bin}/roomkey list")
      system bin/"roomkey", "uninstall"
    end
  end
end
`)
run('node', 'npm/prepare.cjs', '--verify')
const [pack] = JSON.parse(run('npm', 'pack', '--offline', '--ignore-scripts', '--json', '--pack-destination', 'dist'))
const expected = ['package.json', 'README.md', 'LICENSE', 'setup.md', 'npm/roomkey.cjs',
  ...targets.map(t => 'npm/bin/' + t + '/roomkey')]
assert.deepEqual(pack.files.map(f => f.path).sort(), expected.sort())
console.log('Verified four native binaries and npm contents for Roomkey ' + version)
