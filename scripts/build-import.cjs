'use strict'

const { execFileSync } = require('node:child_process')
const { mkdirSync, copyFileSync } = require('node:fs')
const path = require('node:path')

const root = path.resolve(__dirname, '..')
const crate = path.join(root, 'native', 'session-import')
const targetDir = path.join(crate, 'target')
const target = 'x86_64-pc-windows-msvc'
const binary = 'harbor-session-import.exe'
execFileSync('cargo', ['build', '--locked', '--release', '--target', target,
  '--manifest-path', path.join(crate, 'Cargo.toml'), '--target-dir', targetDir], { stdio: 'inherit' })
const binDir = path.join(root, 'native', 'bin')
mkdirSync(binDir, { recursive: true })
copyFileSync(path.join(targetDir, target, 'release', binary), path.join(binDir, binary))
