'use strict'

const {spawn} = require('node:child_process')
const path = require('node:path')

const MAX_OUT = 96 * 1024 * 1024
const TIMEOUT_MS = 120000

function helperPath() {
  const packaged = path.basename(path.dirname(__dirname)) === 'app.asar'
  if (packaged && process.resourcesPath) return path.join(process.resourcesPath, 'harbor-session-import.exe')
  return path.join(__dirname, '..', 'native', 'bin', 'harbor-session-import.exe')
}

function sanitized() {
  return Error('세션 파일을 처리할 수 없습니다.')
}

async function runRust(text, single, stem) {
  return await new Promise((resolve, reject) => {
    let child
    try {
      child = spawn(helperPath(), [], {windowsHide: true, stdio: ['pipe', 'pipe', 'ignore']})
    } catch {
      reject(sanitized()); return
    }
    const chunks = []
    let outLen = 0
    let settled = false
    let timer = null
    function fail() {
      if (settled) return
      settled = true
      if (timer) clearTimeout(timer)
      try { child.kill() } catch {}
      reject(sanitized())
    }
    timer = setTimeout(fail, TIMEOUT_MS)
    child.stdout.on('data', (buf) => {
      if (settled) return
      outLen += buf.length
      if (outLen > MAX_OUT) { fail(); return }
      chunks.push(buf)
    })
    child.stdout.on('error', fail)
    child.stdin.on('error', (err) => {
      // EPIPE means the child closed stdin early; the close handler decides the outcome.
      if (err && err.code === 'EPIPE') return
      fail()
    })
    child.on('error', fail)
    child.on('close', (code) => {
      if (settled) return
      settled = true
      if (timer) clearTimeout(timer)
      if (code !== 0) { reject(sanitized()); return }
      let parsed
      try { parsed = JSON.parse(Buffer.concat(chunks).toString('utf8')) }
      catch { reject(sanitized()); return }
      const records = parsed && parsed.records
      const skipped = parsed && parsed.skipped
      if (!Array.isArray(records) || !Number.isInteger(skipped) || skipped < 0) { reject(sanitized()); return }
      for (const r of records) {
        if (!Array.isArray(r) || r.length !== 6 || r.some(v => typeof v !== 'string')) { reject(sanitized()); return }
      }
      resolve({records, skipped})
    })
    try {
      child.stdin.end(JSON.stringify({text, single, stem}), 'utf8')
    } catch {
      fail()
    }
  })
}

async function extract(text, single, stem) {
  const backend = process.env.HARBOR_IMPORT_BACKEND
  if (backend === 'js') return null
  if (backend === 'rust') {
    try { return await runRust(text, single, stem) }
    catch { throw sanitized() }
  }
  try { return await runRust(text, single, stem) }
  catch { return null }
}

module.exports = {extract}
