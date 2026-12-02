'use strict'

const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')
const { parse, preview } = require('../app/import-sessions')

test('Rust import preview matches saved JS behavior for MobaXterm exports', async t => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'harbor-import-test-'))
  t.after(() => fs.rm(dir, { recursive: true, force: true }))
  const oldBackend = process.env.HARBOR_IMPORT_BACKEND
  process.env.HARBOR_IMPORT_BACKEND = 'rust'
  t.after(() => {
    if (oldBackend === undefined) delete process.env.HARBOR_IMPORT_BACKEND
    else process.env.HARBOR_IMPORT_BACKEND = oldBackend
  })

  const samples = [
    ['group.mxtsessions', '[Bookmarks_1]\r\nSubRep=팀/하위\r\n운영=#1#0%server.invalid%22%user#\r\nRDP=#1#2%skip'],
    ['single.moba', '; logout #109#0%[2001:db8::1]%2222%<default>#'],
    ['empty.moba', ''],
    ['wind.sessions', '[{"session.protocol":"SSH","session.target":"user@host.invalid:2222"}]'],
  ]
  for (const [filename, source] of samples) {
    const file = path.join(dir, filename)
    await fs.writeFile(file, source)
    assert.deepEqual(await preview(file), { ...parse(source, file), filename })
  }
  const group = await preview(path.join(dir,'group.mxtsessions'))
  assert.equal(group.skipped,1)
  assert.deepEqual(group.rows,[{name:'운영',host:'server.invalid',port:22,user:'user',
    group:['팀','하위'],keyFile:'',needsKey:false}])
})

test('missing native helper falls back for MobaXterm and leaves WindTerm usable', async t => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'harbor-fallback-'))
  t.after(() => fs.rm(dir, { recursive:true, force:true }))
  const appDir = path.join(dir, 'app')
  await fs.mkdir(appDir)
  for (const name of ['import-sessions.js', 'native-import.js']) {
    await fs.copyFile(path.resolve(__dirname,'../app',name),path.join(appDir,name))
  }
  const isolated = require(path.join(appDir,'import-sessions.js'))
  const oldBackend = process.env.HARBOR_IMPORT_BACKEND
  t.after(() => {
    if (oldBackend === undefined) delete process.env.HARBOR_IMPORT_BACKEND
    else process.env.HARBOR_IMPORT_BACKEND = oldBackend
  })
  delete process.env.HARBOR_IMPORT_BACKEND
  const moba = path.join(dir,'session.moba')
  const text = '#1#0%host.invalid%22%demo'
  await fs.writeFile(moba,text)
  assert.deepEqual(await isolated.preview(moba),{...parse(text,moba),filename:'session.moba'})
  process.env.HARBOR_IMPORT_BACKEND = 'rust'
  await assert.rejects(() => isolated.preview(moba), {message:'세션 파일을 처리할 수 없습니다.'})
  const wind = path.join(dir,'user.sessions')
  const windText = '[{"session.protocol":"SSH","session.target":"fixture.invalid"}]'
  await fs.writeFile(wind,windText)
  assert.deepEqual(await isolated.preview(wind),{...parse(windText,wind),filename:'user.sessions'})
})
