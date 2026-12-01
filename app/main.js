const { app, BrowserWindow, ipcMain, dialog, Menu, utilityProcess, clipboard, screen } = require('electron')
const path = require('node:path')
const store = require('./store')
const importer = require('./import-sessions')
const { randomUUID } = require('node:crypto')
const previews = new Map()

app.setName('Harbor SSH')
const profiles = new Map()
const requests = new Map()
let win, service, seq = 0, quitting = false
const children = new Map()
const viewWindow = key => children.get(key) || win
function showRoot() {
  if (!win || win.isDestroyed()) return
  if (win.isMinimized()) win.restore()
  win.show(); win.focus()
}
app.on('before-quit',()=>{ quitting = true })

async function verify(proc,id,fingerprint) {
  // The connection proceeds only on an explicit ok; any failure here must reject the key.
  let ok = false, error
  try {
    const profile = profiles.get(id)
    if (!profile) throw Error('연결이 종료되었습니다.')
    const endpoint = store.endpoint(profile.host,profile.port)
    const known = store.hostKey(endpoint)
    if (known && known !== fingerprint) throw Error('저장된 서버 키와 지문이 다릅니다. 서버 관리자에게 확인하세요. 서버 키를 교체한 것이 확실하면 세션 편집에서 저장된 서버 키를 삭제한 뒤 다시 연결하세요. 새 지문: '+fingerprint)
    if (!known) {
      const {response} = await dialog.showMessageBox(viewWindow(profile.windowKey),{type:'question',title:'서버 키 확인',
        message:'이 서버를 신뢰하시겠습니까?',detail:profile.host+':'+profile.port+'\n\n서버 관리자에게 받은 SHA-256 지문과 비교하세요.\n'+fingerprint,
        buttons:['취소','신뢰하고 연결'],defaultId:0,cancelId:0,noLink:true})
      if (response!==1 || profiles.get(id)!==profile) throw Error('서버 키 신뢰를 취소했습니다.')
      store.trust(endpoint,fingerprint)
    }
    ok = true
  } catch(err) { error=err.message || '서버 키를 확인하지 못했습니다.' }
  if (service===proc) proc.postMessage({type:'verify',id,ok,error})
}
function persistLogin(id) {
  const entry=profiles.get(id)
  if (!entry?.pendingLogin) return
  const {profile,remember}=entry.pendingLogin
  delete entry.pendingLogin
  store.rememberLogin(profile,remember).then(()=>{
    if (win && !win.isDestroyed()) win.webContents.send('library-updated')
  }).catch(()=>{
    if (win && !win.isDestroyed()) win.webContents.send('ssh-event',{id,type:'notice',data:'인증 정보를 Windows에 저장하지 못했습니다.'})
  })
}
function backend() {
  if (service) return service
  const proc = utilityProcess.fork(path.join(__dirname,'ssh-service.js'),[],{serviceName:'Harbor SSH connections'})
  service=proc
  proc.on('message',msg=>{
    if (msg.type==='verify') return void verify(proc,msg.id,msg.fingerprint)
    if (msg.type==='event') {
      if (msg.event.type==='ready') persistLogin(msg.event.id)
      if (msg.event.type==='closed') profiles.delete(msg.event.id)
      if (win && !win.isDestroyed()) win.webContents.send('ssh-event',msg.event)
      return
    }
    const req=requests.get(msg.seq)
    if (!req) return
    requests.delete(msg.seq)
    if (msg.error) req.reject(Error(msg.error)); else req.resolve(msg.value)
  })
  proc.on('exit',()=>{
    if (service!==proc) return
    service=null
    for (const req of requests.values()) req.reject(Error('SSH 연결 프로세스가 종료되었습니다.'))
    requests.clear()
    for (const id of profiles.keys()) {
      if (win && !win.isDestroyed()) win.webContents.send('ssh-event',{id,type:'closed',data:'SSH 연결 프로세스가 종료되었습니다.'})
    }
    profiles.clear()
  })
  return proc
}
function request(method,...args) {
  const proc=backend(), n=++seq
  return new Promise((resolve,reject)=>{
    requests.set(n,{resolve,reject})
    try { proc.postMessage({type:'call',seq:n,method,args}) }
    catch(err) { requests.delete(n); reject(err) }
  })
}
function stopService() { service?.postMessage({type:'stop'}) }
function handle(name, fn) {
  ipcMain.handle(name, (event, ...args) => {
    if (event.sender !== win?.webContents || event.senderFrame !== win.webContents.mainFrame)
      throw Error('허용되지 않은 창입니다.')
    return fn(...args)
  })
}
handle('list', store.list)
for (const name of ['setFavorite','savePreset','removePreset','library','folderSave','folderRemove','moveProfile']) handle(name,store[name])

function detectImports() {
  return importer.discover({home:app.getPath('home'),documents:app.getPath('documents'),appData:app.getPath('appData')})
}
handle('detectImports',detectImports)
handle('previewImport',async (key,detected)=>{
  let file=detected
  if (file) {
    if (!(await detectImports()).includes(file)) throw Error('파일 선택으로 세션 파일을 다시 지정하세요.')
  } else {
    const result=await dialog.showOpenDialog(viewWindow(key),{title:'세션 파일 선택',properties:['openFile'],
      filters:[{name:'MobaXterm · WindTerm',extensions:['mxtsessions','moba','ini','sessions','json']},{name:'모든 파일',extensions:['*']}]})
    if (result.canceled || !result.filePaths.length) return null
    file=result.filePaths[0]
  }
  const result=await importer.preview(file), token=randomUUID()
  previews.set(key,{token,rows:result.rows})
  return {...result,token}
})
handle('applyImport',(key,token,indices,parentId)=>{
  const preview=previews.get(key)
  if (!preview || preview.token!==token) throw Error('가져올 파일을 다시 선택하세요.')
  const rows=[...new Set(indices)].map(i=>{
    if (!Number.isInteger(i) || !preview.rows[i]) throw Error('올바르지 않은 세션 선택입니다.')
    return preview.rows[i]
  })
  const result=store.importProfiles(rows,parentId)
  previews.delete(key)
  return result
})
handle('cancelImport',key=>{previews.delete(key)})
handle('save', async input => {
  const saved = await store.save(input)
  for (const entry of profiles.values()) if (entry.profileId === saved.id) entry.monitor = saved.monitor !== false
  return saved
})
handle('remove', store.remove)
handle('forgetHostKey', store.forgetHost)
handle('connect',async ({id,profileId,password,cols,rows,windowKey,remember})=>{
  if (profiles.has(id)) throw Error('이미 열린 연결입니다.')
  const marker={}
  profiles.set(id,marker)
  try {
    const profile=await store.credentials(profileId,password)
    if (profiles.get(id)!==marker) throw Error('연결이 종료되었습니다.')
    const pendingLogin=typeof remember==='boolean'?{profile,remember}:null
    profiles.set(id,{host:profile.host,port:profile.port,windowKey,pendingLogin,profileId:profile.id,monitor:profile.monitor!==false})
    return await request('connect',{id,profile,cols,rows})
  } catch(err) { profiles.delete(id); throw err }
})
handle('disconnect',id=>{ profiles.delete(id); if (service) return request('disconnect',id) })
for (const name of ['input','resize','remote','transfer']) handle(name,(...args)=>request(name,...args))
// Status sampling runs commands on the server, so the session's opt-out is enforced here too.
handle('metrics',id=>profiles.get(id)?.monitor===false ? {disabled:true} : request('metrics',id))
handle('dragOut',(id,src,job,windowKey)=>{
  const exe=app.isPackaged ? path.join(process.resourcesPath,'HarborDrag.exe') : path.join(__dirname,'..','native','bin','HarborDrag.exe')
  return request('dragOut',id,src,job,viewWindow(windowKey).getNativeWindowHandle().readBigUInt64LE().toString(),exe)
})
handle('downloadDir',()=>app.getPath('downloads'))
handle('pick', async (type, defaultPath, windowKey) => {
  const properties = type === 'folder' ? ['openDirectory'] :
    type === 'files' ? ['openFile', 'multiSelections'] : ['openFile']
  const result = await dialog.showOpenDialog(viewWindow(windowKey), { properties, defaultPath: defaultPath || undefined })
  return result.filePaths
})

handle('clipboardRead',()=>clipboard.readText())
handle('clipboardWrite',text=>clipboard.writeText(text))
handle('windowBounds',()=>[...children,['main',win]].filter(([,w])=>w?.isVisible()&&!w.isMinimized())
  .map(([key,w])=>({key,...w.getContentBounds(),focused:w.isFocused()})))
handle('workspaceGeometry',()=>[...children,['main',win]].map(([key,w])=>({key,...w.getNormalBounds(),maximized:w.isMaximized(),focused:w.isFocused()})))
handle('placeWorkspace',(key,box)=>{
  const w=viewWindow(key), area=screen.getDisplayMatching(box).workArea
  const width=Math.min(area.width,box.width), height=Math.min(area.height,box.height)
  if(w.isMaximized()) w.unmaximize()
  w.setBounds({width,height,x:Math.max(area.x,Math.min(box.x,area.x+area.width-width)),
    y:Math.max(area.y,Math.min(box.y,area.y+area.height-height))})
  if(box.maximized) w.maximize()
})
handle('focusWorkspace',key=>{
  const w = viewWindow(key)
  if (w.isMinimized()) w.restore()
  w.show(); w.focus()
})
handle('releaseWindow',key=>{
  const w = children.get(key)
  if (w && !w.isDestroyed()) w.destroy()
})
function configurePopouts() {
  win.webContents.setWindowOpenHandler(({url,frameName})=>{
    if (url!=='about:blank' || !/^harbor-[a-f0-9-]{36}$/.test(frameName) || children.has(frameName))
      return {action:'deny'}
    return {action:'allow',overrideBrowserWindowOptions:{
      minWidth:720,minHeight:470,backgroundColor:'#232321',autoHideMenuBar:true,
      icon:path.join(__dirname,'icon.ico'),webPreferences:{sandbox:true,contextIsolation:true,nodeIntegration:false}
    }}
  })
  win.webContents.on('did-create-window',(child,{frameName})=>{
    children.set(frameName,child)
    win.webContents.setBackgroundThrottling(false)
    child.webContents.setWindowOpenHandler(()=>({action:'deny'}))
    child.webContents.on('will-navigate',e=>e.preventDefault())
    child.on('close',e=>{
      if (quitting || !win || win.isDestroyed() || win.webContents.isCrashed()) return
      e.preventDefault()
      win.webContents.send('workspace-close',frameName)
    })
    child.on('closed',()=>{
      children.delete(frameName)
      previews.delete(frameName)
      if (!quitting && !children.size && win && !win.isDestroyed()) {
        win.webContents.setBackgroundThrottling(true)
        if (!win.isVisible()) showRoot()
      }
    })
  })
  win.on('close',e=>{
    if (!quitting && children.size && !win.webContents.isCrashed()) { e.preventDefault(); win.hide() }
  })
}

if (!app.requestSingleInstanceLock()) app.quit()
else {
  app.on('second-instance',showRoot)
  app.whenReady().then(() => {
    Menu.setApplicationMenu(null)
    win = new BrowserWindow({ width: 1350, height: 860, minWidth: 780, minHeight: 540,
      backgroundColor: '#232321', icon: path.join(__dirname, 'icon.ico'), title: 'Harbor SSH',
      webPreferences: { preload: path.join(__dirname, 'preload.js'), contextIsolation: true,
        sandbox: true, nodeIntegration: false, webviewTag: false } })
    configurePopouts()
    win.webContents.on('will-navigate', event => event.preventDefault())
    win.webContents.on('will-attach-webview', event => event.preventDefault())
    win.webContents.session.setPermissionRequestHandler((_wc, _permission, callback) => callback(false))
    win.webContents.on('render-process-gone', () => { stopService() })
    win.on('closed', () => { stopService(); win = null })
    win.loadFile(path.join(__dirname, 'index.html'))
  })
  app.on('window-all-closed', () => app.quit())
}

