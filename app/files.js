const fs = require('node:fs')
const fsp = fs.promises
const path = require('node:path')
const { randomUUID } = require('node:crypto')
const { Transform } = require('node:stream')
const { pipeline } = require('node:stream/promises')

// Bounds for one folder transfer, so a hostile listing cannot grow without end.
const maxDepth = 64, maxEntries = 1000000

function call(sftp, method, ...args) {
  return new Promise((resolve, reject) =>
    sftp[method](...args, (err, result) => err ? reject(err) : resolve(result)))
}

function validRemoteName(name) {
  return typeof name === 'string' && !['', '.', '..'].includes(name) && !/[\/\0]/.test(name)
}

function windowsName(name) {
  if (!validRemoteName(name) || /[\\:*?"<>|\x00-\x1f]|[. ]$/.test(name) ||
      /^(CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[0-9¹²³])\s*(?:\.|$)/i.test(name))
    throw Error('Windows에서 저장할 수 없는 파일 이름입니다.')
  return name
}

async function remoteList(sftp, dir) {
  const current = await call(sftp, 'realpath', dir || '.')
  const files = await call(sftp, 'readdir', current)
  const entries = files.filter(item => validRemoteName(item.filename)).map(({ filename, attrs }) =>
    ({ name: filename, path: path.posix.join(current, filename), dir: attrs.isDirectory(),
      file: attrs.isFile(), link: attrs.isSymbolicLink(), size: attrs.size, mode: attrs.mode, mtime: attrs.mtime }))
  return { current, parent: path.posix.dirname(current), entries }
}

async function copyFile(sftp, direction, src, destDir, signal, report) {
  const upload = direction === 'upload'
  if (!upload && direction !== 'download') throw Error('잘못된 전송 방향입니다.')
  const name = upload ? path.basename(src) : windowsName(path.posix.basename(src))
  const p = upload ? path.posix : path
  const dest = p.join(destDir, name)
  const temp = p.join(destDir, '.harbor-' + randomUUID() + '.part')
  const stat = upload ? await fsp.lstat(src) : await call(sftp, 'lstat', src)
  if (!stat.isFile()) throw Error('일반 파일을 선택하세요.')
  try {
    if (upload) await call(sftp, 'lstat', dest)
    else await fsp.lstat(dest)
    throw Error('같은 이름의 파일이 이미 있습니다.')
  } catch (err) {
    if (err.code !== 2 && err.code !== 'ENOENT') throw err
  }
  signal.throwIfAborted()
  let bytes = 0
  let updated = 0
  const meter = new Transform({ transform(chunk, encoding, next) {
    bytes += chunk.length
    // Stop as soon as the source outgrows its announced size; a server must not fill the disk.
    if (bytes > stat.size) return next(Error('전송 중 원본 파일 크기가 변경되었습니다.'))
    if (Date.now() - updated > 120) {
      updated = Date.now()
      report(bytes, stat.size)
    }
    next(null, chunk)
  } })
  const input = upload ? fs.createReadStream(src) : sftp.createReadStream(src)
  const output = upload ? sftp.createWriteStream(temp, { flags: 'wx', mode: 0o600 }) :
    fs.createWriteStream(temp, { flags: 'wx' })
  let created = false
  output.once('open', () => { created = true })
  try {
    await pipeline(input, meter, output, { signal })
    signal.throwIfAborted()
    if (bytes !== stat.size) throw Error('전송 중 원본 파일 크기가 변경되었습니다.')
    if (upload) await call(sftp, 'rename', temp, dest)
    else {
      try { await fsp.link(temp, dest) }
      catch (err) {
        if (!['EPERM', 'ENOTSUP', 'EOPNOTSUPP', 'ENOSYS'].includes(err.code)) throw err
        await fsp.copyFile(temp, dest, fs.constants.COPYFILE_EXCL)
      }
    }
    report(bytes, stat.size)
  } finally {
    if (created && upload && !sftp.destroyed && !sftp.closed)
      await call(sftp, 'unlink', temp).catch(() => {})
    if (created && !upload) await fsp.unlink(temp).catch(() => {})
  }
}


async function transfer(sftp, direction, src, destDir, signal, report) {
  const upload = direction === 'upload'
  if (!upload && direction !== 'download') throw Error('잘못된 전송 방향입니다.')
  const sourcePath = upload ? path : path.posix
  const targetPath = upload ? path.posix : path
  const name = sourcePath.basename(src)
  if (!upload) windowsName(name)
  if (!validRemoteName(name)) throw Error('전송할 파일이나 폴더를 선택하세요.')
  const stat = file => upload ? fsp.lstat(file) : call(sftp, 'lstat', file)
  const root = await stat(src)
  if (!root.isDirectory()) {
    await copyFile(sftp, direction, src, destDir, signal, report)
    return { files: 1, folders: 0, skipped: 0 }
  }
  const finalPath = targetPath.join(destDir, name)
  async function ensureAbsent() {
    try {
      if (upload) await call(sftp, 'lstat', finalPath)
      else await fsp.lstat(finalPath)
    } catch (err) {
      if (err.code === 2 || err.code === 'ENOENT') return
      throw err
    }
    throw Error('같은 이름의 파일 또는 폴더가 이미 있습니다.')
  }
  await ensureAbsent()
  const entries = []
  let total = 0, skipped = 0, folders = 1
  async function scan(dir, relative, depth = 1) {
    signal.throwIfAborted()
    if (depth > maxDepth) throw Error('폴더가 '+maxDepth+'단계보다 깊어 전송할 수 없습니다.')
    const names = upload ? await fsp.readdir(dir) :
      (await call(sftp, 'readdir', dir)).map(item => item.filename).filter(n => n !== '.' && n !== '..')
    for (const child of names) {
      signal.throwIfAborted()
      if (!validRemoteName(child)) throw Error('잘못된 하위 경로입니다.')
      if (!upload) windowsName(child)
      const file = sourcePath.join(dir, child)
      const info = await stat(file)
      const rel = targetPath.join(relative, child)
      if (entries.length >= maxEntries) throw Error('항목이 '+maxEntries.toLocaleString('ko-KR')+'개를 넘어 한 번에 전송할 수 없습니다.')
      if (info.isDirectory()) {
        folders++
        entries.push({ dir:true, rel })
        await scan(file, rel, depth + 1)
      } else if (info.isFile()) {
        total += info.size
        entries.push({ file, rel, size:info.size })
      } else skipped++
    }
  }
  await scan(src, '')
  signal.throwIfAborted()
  const stage = targetPath.join(destDir, '.harbor-' + randomUUID() + '.part')
  const created = []
  async function mkdir(file) {
    if (upload) await call(sftp, 'mkdir', file, { mode: 0o700 })
    else await fsp.mkdir(file)
    created.push({ file, dir:true })
  }
  let completed = 0, count = 0
  try {
    await mkdir(stage)
    for (const entry of entries) {
      signal.throwIfAborted()
      const dest = targetPath.join(stage, entry.rel)
      if (entry.dir) await mkdir(dest)
      else {
        await copyFile(sftp, direction, entry.file, targetPath.dirname(dest), signal,
          n => report(completed + n, total))
        created.push({file:dest, dir:false})
        completed += entry.size
        count++
      }
    }
    signal.throwIfAborted()
    await ensureAbsent()
    if (upload) await call(sftp, 'rename', stage, finalPath)
    else await fsp.rename(stage, finalPath)
    return { files:count, folders, skipped }
  } catch (err) {
    for (const item of created.reverse()) {
      if (upload && (sftp.destroyed || sftp.closed || signal.aborted)) break
      if (upload) await call(sftp, item.dir ? 'rmdir' : 'unlink', item.file).catch(() => {})
      else if (item.dir) await fsp.rmdir(item.file).catch(() => {})
      else await fsp.unlink(item.file).catch(() => {})
    }
    throw err
  }
}

module.exports = { windowsName, remoteList, call, transfer }

