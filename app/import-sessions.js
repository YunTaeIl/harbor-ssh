'use strict'

const fs = require('node:fs/promises')
const path = require('node:path')
const native = require('./native-import')

function decode(bytes) {
  if (bytes[0]===0xff && bytes[1]===0xfe) return new TextDecoder('utf-16le').decode(bytes)
  if (bytes[0]===0xfe && bytes[1]===0xff) return new TextDecoder('utf-16be').decode(bytes)
  try { return new TextDecoder('utf-8',{fatal:true}).decode(bytes) }
  catch {
    try { return new TextDecoder('euc-kr',{fatal:true}).decode(bytes) }
    catch { return new TextDecoder('windows-1252').decode(bytes) }
  }
}

function parse(text, filename, raw) {
  const rows = []
  let skipped = 0
  function add(name, host, port, user, group, identityFile) {
    name=String(name || host || '').trim()
    host=String(host || '').trim().replace(/^\[([^\]]+)\]$/,'$1')
    user=String(user || '').trim()
    port=Number(port || 22)
    const parts=String(group || '').split(/[\\/]/).map(s=>s.trim()).filter(Boolean)
    if (!name || !host || /[\s@\/\\\x00-\x1f]/.test(host) || !Number.isInteger(port) || port<1 || port>65535) {
      skipped++; return
    }
    // Only carry a local, drive-qualified reference; source-relative paths need a new selection.
    const localKey=typeof identityFile==='string' && /^[a-z]:[\\/]/i.test(identityFile) && !/[\x00-\x1f]/.test(identityFile)
    const keyFile=localKey?path.win32.normalize(identityFile):''
    rows.push({name,host,port,user,group:parts,keyFile,needsKey:!!identityFile && !keyFile})
  }
  if (raw) {
    skipped = raw.skipped
    for (const r of raw.records) add(r[0],r[1],r[2],r[3],r[4],r[5])
    return {source:'MobaXterm',rows,skipped}
  }
  const single=path.extname(filename).toLowerCase()==='.moba'
  if (single || /^\s*\[Bookmarks(?:_[^\]]+)?\]\s*$/im.test(text)) {
    let bookmarks=single,group=''
    for (const line of text.split(/\r?\n/)) {
      const section=line.trim().match(/^\[([^\]]+)\]$/)
      if (section) {
        bookmarks=/^Bookmarks(?:_.+)?$/i.test(section[1]); group=''; continue
      }
      if (!bookmarks) continue
      const pair=/^\s*(?:;\s*logout\s*)?#/.test(line)?null:line.match(/^\s*(.*?)\s*=\s*(.*?)\s*$/)
      if (pair && /^SubRep$/i.test(pair[1])) { group=pair[2]; continue }
      const value=pair?.[2] || line.trim()
      const fields=value.match(/^(?:;\s*logout\s*)?#\d+#([^#]+)/)?.[1].split('%')
      if (!fields) continue
      if (fields[0]!=='0') { skipped++; continue }
      add(pair?.[1] || path.parse(filename).name,fields[1],fields[2],fields[3]==='<default>'?'':fields[3],group,fields[14])
    }
    return {source:'MobaXterm',rows,skipped}
  }
  // WindTerm profiles can contain a JSON array or individual session objects on separate lines.
  const json=text.trim().replace(/"(?:\\.|[^"\\])*"|,\s*(?=[}\]])/g,m=>m.startsWith('"')?m:'')
  let records
  try { records=JSON.parse(json) }
  catch {
    try { records=json.split(/\r?\n/).filter(s=>s.trim()).map(s=>JSON.parse(s.trim().replace(/,$/,''))) }
    catch { throw Error('지원하는 세션 형식이 아닙니다. MobaXterm 북마크 파일이나 WindTerm의 user.sessions를 선택하세요.') }
  }
  if (!Array.isArray(records)) records=records?.sessions || [records]
  if (!Array.isArray(records) || (records.length && !records.some(r=>r?.['session.protocol'])))
    throw Error('WindTerm 세션 목록을 찾을 수 없습니다.')
  for (const r of records) {
    if (String(r?.['session.protocol']).toUpperCase()!=='SSH') { skipped++; continue }
    let target=String(r['session.target'] || '').trim(), user=r['ssh.userName'] || r['ssh.user'] || ''
    const at=target.lastIndexOf('@')
    if (at>=0) { user=target.slice(0,at); target=target.slice(at+1) }
    const endpoint=target.match(/^(\[[^\]]+\]|[^:]+):(\d+)$/)
    add(r['session.label'],endpoint?.[1] || target,r['session.port'] || endpoint?.[2],user,String(r['session.group'] || '').replace(/\s*>\s*/g,'/'),
      r['ssh.identityFilePath.windows'] || r['ssh.identityFilePath'] || r['ssh.identityFilePtah'])
  }
  return {source:'WindTerm',rows,skipped}
}

function isMoba(text, filename) {
  return path.extname(filename).toLowerCase()==='.moba' || /^\s*\[Bookmarks(?:_[^\]]+)?\]\s*$/im.test(text)
}

async function discover({home,documents,appData}) {
  const candidates=[path.join(documents,'MobaXterm','MobaXterm.ini'),path.join(appData,'MobaXterm','MobaXterm.ini'),
    path.join(home,'OneDrive','Documents','MobaXterm','MobaXterm.ini')]
  for (const parent of [home,documents,appData]) {
    const base=path.join(parent,'.wind','profiles')
    const entries=await fs.readdir(base,{withFileTypes:true}).catch(()=>[])
    for (const entry of entries) if (entry.isDirectory()) candidates.push(path.join(base,entry.name,'terminal','user.sessions'))
  }
  const found=await Promise.all([...new Set(candidates)].map(async file=>{
    const stat=await fs.stat(file).catch(()=>null)
    return stat?.isFile()?file:null
  }))
  return found.filter(Boolean)
}

async function preview(file) {
  const info=await fs.stat(file)
  if (!info.isFile() || info.size>64*1024*1024) throw Error('64 MiB 이하의 세션 파일을 선택하세요.')
  const text=decode(await fs.readFile(file))
  if (!isMoba(text, file)) return {...parse(text,file),filename:path.basename(file)}
  const single=path.extname(file).toLowerCase()==='.moba'
  const stem=path.parse(file).name
  const raw=await native.extract(text,single,stem)
  if (!raw) return {...parse(text,file),filename:path.basename(file)}
  return {...parse(text,file,raw),filename:path.basename(file)}
}

module.exports={discover,preview,parse}
