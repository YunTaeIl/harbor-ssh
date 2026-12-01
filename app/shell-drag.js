const path = require('node:path')
const { spawn } = require('node:child_process')
const { createInterface } = require('node:readline')
const { call, windowsName } = require('./files')

async function describeTree(sftp, src, signal) {
  const entries = [], names = new Set()
  let total = 0, skipped = 0
  async function add(file, relative, attrs) {
    signal.throwIfAborted()
    if (!attrs.isDirectory() && !attrs.isFile()) { skipped++; return }
    if (relative.length >= 260) throw Error('Windows 드래그에서 지원하는 상대 경로 길이(259자)를 초과합니다. 다운로드 버튼을 사용하세요.')
    const folded = relative.toUpperCase()
    if (names.has(folded)) throw Error('Windows에서 구분할 수 없는 이름이 폴더에 함께 있습니다.')
    names.add(folded)
    if (entries.length >= 100000) throw Error('항목이 100,000개를 넘어 드래그로 내려받을 수 없습니다. 다운로드 버튼을 사용하세요.')
    const dir = attrs.isDirectory(), size = dir ? 0 : attrs.size
    entries.push({ file, relative, dir, size, mtime:attrs.mtime, sent:0 })
    total += size
    if (dir) {
      const children = await call(sftp,'readdir',file)
      for (const child of children) {
        if (child.filename === '.' || child.filename === '..') continue
        const name = windowsName(child.filename)
        await add(path.posix.join(file,name),relative+'\\'+name,child.attrs)
      }
    }
  }
  await add(src,windowsName(path.posix.basename(src)),await call(sftp,'lstat',src))
  if (!entries.length) throw Error('파일 또는 폴더를 선택하세요.')
  return { entries, total, skipped }
}

function descriptors(entries) {
  // FILEGROUPDESCRIPTORW contains a count followed by 592-byte FILEDESCRIPTORWs.
  const bytes = Buffer.alloc(4+592*entries.length)
  bytes.writeUInt32LE(entries.length)
  entries.forEach((entry,index) => {
    const start = 4+592*index
    const hasTime = Number.isFinite(entry.mtime)
    bytes.writeUInt32LE(0x4004 | (entry.dir ? 0 : 0x40) | (hasTime ? 0x20 : 0),start)
    bytes.writeUInt32LE(entry.dir ? 0x10 : 0x80,start+36)
    if (hasTime) bytes.writeBigUInt64LE(BigInt(entry.mtime+11644473600)*10000000n,start+56)
    bytes.writeUInt32LE(Math.floor(entry.size/0x100000000),start+64)
    bytes.writeUInt32LE(entry.size>>>0,start+68)
    bytes.write(entry.relative,start+72,520,'utf16le')
  })
  return bytes
}

function dragRemote(getSftp, src, signal, windowHandle, exe, report) {
  signal.throwIfAborted()
  return new Promise((resolve,reject) => {
    const child = spawn(exe,[windowHandle],{ windowsHide:true,stdio:['pipe','pipe','ignore'] })
    let sftp, tree, open, error, sent = 0, updated = 0
    const abort = () => { error = Error('세션 연결이 종료되었습니다.'); child.kill() }
    signal.addEventListener('abort',abort,{once:true})
    child.stdin.on('error',()=>{}) // A canceled drop may close the pipe during a reply.
    async function closeFile() {
      const prev = open
      open = null
      if (prev && !signal.aborted && !sftp.destroyed && !sftp.closed)
        await call(sftp,'close',prev.handle).catch(()=>{})
    }
    async function request(line) {
      signal.throwIfAborted()
      if (line === 'LIST') {
        sftp = await getSftp()
        tree = await describeTree(sftp,src,signal)
        return descriptors(tree.entries)
      }
      const match = /^READ (\d+) (\d+) (\d+)$/.exec(line)
      if (!match || !tree) throw Error('잘못된 파일 스트림 요청입니다.')
      const [,index,offset,length] = match.map(Number)
      const entry = tree.entries[index]
      if (!entry || entry.dir || length > 256*1024 || offset+length > entry.size)
        throw Error('파일 읽기 범위가 올바르지 않습니다.')
      if (open?.index !== index) {
        await closeFile()
        const stat = await call(sftp,'lstat',entry.file)
        if (!stat.isFile() || stat.size !== entry.size || stat.mtime !== entry.mtime)
          throw Error('드래그하는 동안 원격 파일이 변경되었습니다.')
        open = { index,handle:await call(sftp,'open',entry.file,'r') }
      }
      // Leave room for SFTP headers even when the shell asks for a 256 KiB block.
      const buffer = Buffer.allocUnsafe(Math.min(length,64*1024))
      const count = await call(sftp,'read',open.handle,buffer,0,buffer.length,offset)
      if (!count) throw Error('원격 파일이 예정보다 일찍 끝났습니다.')
      const end = offset+count
      if (end > entry.sent) { sent += end-entry.sent; entry.sent=end }
      if (Date.now()-updated > 120 || sent === tree.total) { updated=Date.now(); report(sent,tree.total) }
      return buffer.subarray(0,count)
    }

    let pending = Promise.resolve()
    const lines = createInterface({input:child.stdout})
    lines.on('line',line=>{
      pending = pending.then(async()=>{
        try {
          if (error) throw error
          const payload = await request(line)
          const header = Buffer.alloc(4)
          header.writeUInt32LE(payload.length)
          if (child.stdin.writable) child.stdin.write(Buffer.concat([header,payload]))
        } catch (err) {
          error = err
          if (child.stdin.writable) child.stdin.write(Buffer.alloc(4,0xff))
        }
      })
    })
    child.on('error',err=>{ error = err })
    child.on('close',async code=>{
      signal.removeEventListener('abort',abort)
      await pending
      await closeFile()
      if (error || (code !== 0 && code !== 1)) reject(error || Error('Windows에서 파일 복사를 완료하지 못했습니다.'))
      else resolve({ canceled:code === 1, skipped:tree?.skipped || 0 })
    })
  })
}
module.exports = { dragRemote }
