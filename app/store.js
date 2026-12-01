const { app, safeStorage } = require('electron')
const fs = require('node:fs')
const path = require('node:path')
const { randomUUID } = require('node:crypto')

function location() {
  return path.join(app.getPath('userData'), 'sessions.json')
}

function read() {
  try {
    const data = JSON.parse(fs.readFileSync(location(), 'utf8'))
    if (!Array.isArray(data.sessions) || !data.hosts) throw Error('잘못된 세션 파일입니다.')
    data.folders ??= []
    return data
  } catch (err) {
    if (err.code === 'ENOENT') return { sessions: [], folders: [], hosts: {} }
    throw err
  }
}

function write(data) {
  const file = location()
  fs.mkdirSync(path.dirname(file), { recursive: true })
  const temp = file + '.' + randomUUID() + '.tmp'
  try {
    fs.writeFileSync(temp, JSON.stringify(data, null, 2), { mode: 0o600 })
    fs.renameSync(temp, file)
  } finally {
    fs.rmSync(temp, { force: true })
  }
}

function publicProfile({ secret, ...rest }) {
  return { folderId: '', ...rest, remembered: Boolean(secret) }
}

async function save(input) {
  const name = input.name.trim()
  const host = input.host.trim()
  const user = input.user.trim()
  const port = Number(input.port)
  const auth = input.auth === 'key' ? 'key' : 'password'
  const keyFile = auth === 'key' ? input.keyFile.trim() : ''
  if (!name || !host || !user || !Number.isInteger(port) || port < 1 || port > 65535)
    throw Error('세션 이름, 호스트, 사용자 이름과 포트(1–65535)를 확인하세요.')
  if (auth === 'key' && !keyFile) throw Error('개인 키 파일을 선택하세요.')
  const encrypted = input.remember && input.password && !input.verifyOnConnect
    ? (await safeStorage.encryptStringAsync(input.password)).toString('base64') : null
  const data = read()
  const prev = data.sessions.find(item => item.id === input.id)
  if (input.id && !prev) throw Error('이 세션은 이미 삭제되었습니다.')
  const sameIdentity = prev && prev.host === host && prev.port === port && prev.user === user &&
    prev.auth === auth && prev.keyFile === keyFile
  const folderId = input.folderId ?? prev?.folderId ?? ''
  requireFolder(data,folderId)
  const session = { monitor:input.monitor!==false, autoRemember:!!input.remember, keyUnlocked:!!(input.remember && sameIdentity && prev.keyUnlocked),
    credentialVersion:randomUUID(), folderId, id: prev?.id || randomUUID(), name, host, port, user, auth, keyFile,
    secret: input.remember ? encrypted || (sameIdentity ? prev.secret : null) : null }
  if (prev) data.sessions[data.sessions.indexOf(prev)] = session
  else data.sessions.push(session)
  write(data)
  return publicProfile(session)
}

async function credentials(id, supplied) {
  const session = read().sessions.find(item => item.id === id)
  if (!session) throw Error('저장된 세션을 찾을 수 없습니다.')
  const secret = supplied ?? (session.secret ?
    (await safeStorage.decryptStringAsync(Buffer.from(session.secret, 'base64'))).result : '')
  return { ...publicProfile(session), secret }
}

function remove(id) {
  const data = read()
  data.sessions = data.sessions.filter(item => item.id !== id)
  write(data)
}

const endpoint = (host, port) => JSON.stringify([host.toLowerCase(), port])
function hostKey(host) { return read().hosts[host] }
function forgetHost(id) {
  const data = read(), session = data.sessions.find(item => item.id === id)
  if (!session) throw Error('이 세션은 이미 삭제되었습니다.')
  delete data.hosts[endpoint(session.host, session.port)]
  write(data)
}
function trust(host, fingerprint) {
  const data = read()
  if (data.hosts[host] && data.hosts[host] !== fingerprint) throw Error('서버 키가 변경되었습니다.')
  data.hosts[host] = fingerprint
  write(data)
}

function library() {
  const data=read()
  const sessions=data.sessions.map(s=>({...publicProfile(s), hostKey:data.hosts[endpoint(s.host,s.port)] || ''}))
  return {folders:data.folders, sessions, presets:data.presets || [], favorites:data.favorites || {}}
}

function requireFolder(data,id) {
  if (!id) return
  if (!data.folders.some(f=>f.id===id)) throw Error('폴더를 찾을 수 없습니다. 보관함을 다시 열어 주세요.')
}

function folderSave({id,name,parentId=''}) {
  const data=read()
  requireFolder(data,id)
  requireFolder(data,parentId)
  name=name.trim()
  if (!name || name.includes('/') || name.includes('\\')) throw Error('폴더 이름에는 / 또는 역슬래시를 쓸 수 없습니다. 이름을 확인하세요.')
  let ancestor=parentId
  while (ancestor) {
    if (id===ancestor) throw Error('폴더를 자기 하위로 옮길 수 없습니다.')
    ancestor=data.folders.find(f=>f.id===ancestor).parentId
  }
  if (data.folders.some(f=>f.id!==id && f.parentId===parentId && f.name.toLowerCase()===name.toLowerCase()))
    throw Error('같은 위치에 같은 이름의 폴더가 있습니다.')
  const folder=data.folders.find(f=>f.id===id) || {id:randomUUID()}
  if (!id) data.folders.push(folder)
  Object.assign(folder,{name,parentId})
  write(data)
  return folder.id
}

function folderRemove(id) {
  const data=read(), folder=data.folders.find(f=>f.id===id)
  if (!folder) throw Error('폴더를 찾을 수 없습니다.')
  const siblings=new Set(data.folders.filter(f=>f.id!==id && f.parentId===folder.parentId).map(f=>f.name.toLowerCase()))
  if (data.folders.some(f=>f.parentId===id && siblings.has(f.name.toLowerCase())))
    throw Error('상위 폴더에 같은 이름의 하위 폴더가 있습니다. 이름을 바꾼 뒤 다시 시도하세요.')
  for (const p of data.sessions) if (p.folderId===id) p.folderId=folder.parentId
  for (const f of data.folders) if (f.parentId===id) f.parentId=folder.parentId
  data.folders=data.folders.filter(f=>f!==folder)
  write(data)
}

function moveProfile(id,folderId) {
  const data=read()
  requireFolder(data,folderId)
  const p=data.sessions.find(p=>p.id===id)
  if (!p) throw Error('이 세션은 이미 삭제되었습니다.')
  p.folderId=folderId
  write(data)
}

function importProfiles(rows,parentId='') {
  const data=read()
  requireFolder(data,parentId)
  const folderKey=(id,name)=>JSON.stringify([id,name.toLowerCase()])
  const byFolder=new Map(data.folders.map(f=>[folderKey(f.parentId,f.name),f.id]))
  const identity=p=>JSON.stringify([p.folderId || '',p.name,p.host.toLowerCase(),p.port,p.user])
  const existing=new Set(data.sessions.map(identity))
  let added=0
  for (const row of rows) {
    let folderId=parentId
    for (const name of row.group) {
      const key=folderKey(folderId,name)
      if (!byFolder.has(key)) {
        const id=randomUUID()
        data.folders.push({id,parentId:folderId,name})
        byFolder.set(key,id)
      }
      folderId=byFolder.get(key)
    }
    const {name,host,port,user,keyFile}=row
    const p={folderId,id:randomUUID(),name,host,port,user,auth:keyFile?'key':'password',keyFile,secret:null}
    const key=identity(p)
    if (existing.has(key)) continue
    data.sessions.push(p); existing.add(key); added++
  }
  if (added) write(data)
  return {added,duplicates:rows.length-added}
}

async function rememberLogin(profile, remember) {
  const encrypted=remember && profile.secret ? (await safeStorage.encryptStringAsync(profile.secret)).toString('base64') : null
  const data=read(), session=data.sessions.find(p=>p.id===profile.id)
  if (!session || session.credentialVersion!==profile.credentialVersion) return
  session.secret=encrypted
  session.autoRemember=remember
  session.keyUnlocked=remember && session.auth==='key' && !profile.secret
  session.credentialVersion=randomUUID()
  write(data)
}

function setFavorite({host,port,user},dir,enabled) {
  if (typeof dir!=='string' || !dir || dir.includes('\0')) throw Error('원격 폴더를 먼저 여세요.')
  const data=read(), key=JSON.stringify([host.toLowerCase(),port,user])
  data.favorites ??= {}
  const paths=new Set(data.favorites[key] || [])
  if (enabled) paths.add(dir); else paths.delete(dir)
  data.favorites[key]=[...paths]
  write(data)
}

function savePreset(name,windows) {
  name=name.trim()
  if (!name || !Array.isArray(windows) || !windows.some(w=>w.tabs.length)) throw Error('열린 세션과 프리셋 이름이 필요합니다.')
  const data=read()
  if (windows.some(w=>w.tabs.some(t=>!data.sessions.some(p=>p.id===t.profileId))))
    throw Error('보관함에서 삭제된 세션이 열려 있습니다. 해당 탭을 닫은 뒤 다시 저장하세요.')
  data.presets ??= []
  if (data.presets.some(p=>p.name===name)) throw Error('같은 이름의 프리셋이 있습니다.')
  data.presets.push({id:randomUUID(),name,windows})
  write(data)
}
function removePreset(id) {
  const data=read()
  data.presets=(data.presets || []).filter(p=>p.id!==id)
  write(data)
}
module.exports = { endpoint, forgetHost, rememberLogin, setFavorite, savePreset, removePreset, library, folderSave, folderRemove, moveProfile, importProfiles, save, remove, credentials, hostKey, trust, list: () => read().sessions.map(publicProfile) }

