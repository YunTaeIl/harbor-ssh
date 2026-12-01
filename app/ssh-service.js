const fs = require('node:fs/promises')
const { createHash } = require('node:crypto')
const { Client } = require('ssh2')
const files = require('./files')
const metrics = require('./metrics')
const { dragRemote } = require('./shell-drag')
const port = process.parentPort
const connections = new Map()
const handlers = new Map()
const handle = (name,fn) => handlers.set(name,fn)
function send(id,type,data) { port.postMessage({type:'event',event:{id,type,data}}) }
function conn(id) {
  const c = connections.get(id)
  if (!c) throw Error('연결이 종료되었습니다.')
  return c
}
function end(id) {
  const c = connections.get(id)
  if (!c) return
  connections.delete(id)
  c.abort.abort()
  c.client.end()
  c.client.destroy()
}
function describe(err) {
  if (err.level === 'client-authentication') return '인증에 실패했습니다. 사용자 이름과 인증 정보를 확인하세요.'
  if (err.code === 'ECONNREFUSED') return '서버가 연결을 거부했습니다. 주소와 포트를 확인하세요.'
  if (err.code === 'ENOTFOUND') return '서버 주소를 찾을 수 없습니다.'
  return err.message
}

async function connect({ id, profile, cols, rows }) {
  if (connections.has(id)) throw Error('이미 열린 연결입니다.')
  const client = new Client()
  const c = { client, abort: new AbortController() }
  connections.set(id, c)
  let reason = ''
  client.on('error', err => { if (!reason) reason = describe(err) })
  client.on('close', () => {
    if (connections.get(id) !== c) return
    connections.delete(id)
    c.abort.abort()
    send(id, 'closed', reason || '서버에서 연결을 종료했습니다.')
  })
  try {
    const key = profile.auth === 'key' ? await fs.readFile(profile.keyFile) : undefined
    c.abort.signal.throwIfAborted()
    client.once('ready', () => {
      client.shell({ term: 'xterm-256color', cols: cols || 80, rows: rows || 24 }, (err, shell) => {
        if (err) { reason = describe(err); client.end(); return }
        c.shell = shell
        shell.on('data', chunk => send(id, 'output', chunk))
        shell.stderr.on('data', chunk => send(id, 'output', chunk))
        shell.on('error', err => { reason = describe(err); client.end() })
        shell.on('close', () => client.end())
        send(id, 'ready')
      })
    })
    function verify(keyBytes, done) {
      const fingerprint = 'SHA256:' + createHash('sha256').update(keyBytes).digest('base64').replace(/=+$/, '')
      c.verify = (ok, error) => {
        if (ok !== true) reason = error || '서버 키를 확인하지 못했습니다.'
        done(ok === true)
      }
      port.postMessage({ type:'verify', id, fingerprint })
    }
    client.connect({ host: profile.host, port: profile.port, username: profile.user,
      privateKey: key, ...(key ? { passphrase: profile.secret || undefined } : { password: profile.secret }),
      readyTimeout: 60000, keepaliveInterval: 15000, hostVerifier: verify })
  } catch (err) { end(id); throw err }
}
async function getSftp(c) {
  if (!c.sftp) {
    c.sftp = files.call(c.client, 'sftp').then(sftp => {
      sftp.on('error', () => {})
      sftp.once('close', () => { c.sftp = null })
      return sftp
    }).catch(err => { c.sftp = null; throw err })
  }
  return c.sftp
}

handle('connect', connect)
handle('disconnect', end)
handle('input', (id, input) => {
  const shell = conn(id).shell
  if (!shell?.writable || shell.destroyed) throw Error('입력할 수 없는 세션입니다.')
  return new Promise((resolve,reject) => shell.write(input, err => err ? reject(err) : resolve()))
})
handle('resize', (id, cols, rows) => conn(id).shell?.setWindow(rows, cols, 0, 0))
handle('dragOut', (id,src,job,windowHandle,exe) => {
  const c = conn(id)
  return dragRemote(() => getSftp(c),src,c.abort.signal,windowHandle,exe,
    (bytes,total) => send(id,'progress',{job,bytes,total}))
})
handle('metrics', id => metrics.sample(conn(id)))
handle('remote', async (id, dir) => files.remoteList(await getSftp(conn(id)), dir))
handle('transfer', async (id, direction, src, dest, job) => {
  const c = conn(id)
  return files.transfer(await getSftp(c), direction, src, dest, c.abort.signal,
    (bytes, total) => send(id, 'progress', { job, bytes, total }))
})

port.on('message',async ({data:msg})=>{
  if (msg.type === 'verify') {
    const c = connections.get(msg.id)
    if (c?.verify) { const done = c.verify; delete c.verify; done(msg.ok, msg.error) }
    return
  }
  if (msg.type === 'stop') {
    for (const id of connections.keys()) end(id)
    process.exit(0)
  }
  try {
    const fn = handlers.get(msg.method)
    if (!fn) throw Error('지원하지 않는 작업입니다.')
    const value = await fn(...msg.args)
    port.postMessage({type:'result',seq:msg.seq,value})
  } catch (err) { port.postMessage({type:'result',seq:msg.seq,error:err.message}) }
})
