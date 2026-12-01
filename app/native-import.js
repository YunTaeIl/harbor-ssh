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

function validate(result) {
  if (!result || typeof result !== 'object' || Array.isArray(result)) return false
  if (result.source !== 'MobaXterm' && result.source !== 'WindTerm') return false
  if (!Array.isArray(result.rows)) return false
  if (!Number.isSafeInteger(result.skipped) || result.skipped < 0) return false
  for (const row of result.rows) {
    if (!row || typeof row !== 'object' || Array.isArray(row)) return false
    if (typeof row.name !== 'string' || typeof row.host !== 'string' || typeof row.user !== 'string') return false
    if (!Number.isInteger(row.port) || row.port < 1 || row.port > 65535) return false
    if (!Array.isArray(row.group) || row.group.some(g => typeof g !== 'string')) return false
    if (typeof row.keyFile !== 'string') return false
    if (typeof row.needsKey !== 'boolean') return false
  }
  return true
}

async function runRust(bytes, filename) {
  return await new Promise((resolve, reject) => {
    let child
    try {
      child = spawn(helperPath(), ['--import', filename], {windowsHide: true, stdio: ['pipe', 'pipe', 'ignore']})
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
      if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) { reject(sanitized()); return }
      const hasResult = Object.prototype.hasOwnProperty.call(parsed, 'result')
      const hasError = Object.prototype.hasOwnProperty.call(parsed, 'error')
      if (hasResult === hasError) { reject(sanitized()); return }
      if (hasError) {
        if (parsed.error === 'invalid-format' || parsed.error === 'missing-sessions') {
          resolve({error: parsed.error}); return
        }
        reject(sanitized()); return
      }
      if (validate(parsed.result)) { resolve(parsed.result); return }
      reject(sanitized())
    })
    try {
      child.stdin.end(bytes)
    } catch {
      fail()
    }
  })
}

async function extract(bytes, filename) {
  const backend = process.env.HARBOR_IMPORT_BACKEND
  if (backend === 'js') return null
  if (backend === 'rust') {
    try { return await runRust(bytes, filename) }
    catch { throw sanitized() }
  }
  try { return await runRust(bytes, filename) }
  catch { return null }
}

module.exports = {extract}
