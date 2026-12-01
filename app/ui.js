'use strict'
const native = window.harbor
const icons = {
  sidebar: 'M3 4h18v16H3z M9 4v16',
  down: 'M12 3v13 M7 11l5 5 5-5 M4 17v4h16v-4',
  grid: 'M3 3h7v7H3z M14 3h7v7h-7z M3 14h7v7H3z M14 14h7v7h-7z',
  plus: 'M12 5v14 M5 12h14', search: 'M17 17l4 4 M18 10a8 8 0 1 1-16 0 8 8 0 0 1 16 0',
  server: 'M3 3h18v7H3z M3 14h18v7H3z M6 6.5h2 M6 17.5h2',
  monitor: 'M2 3h20v14H2z M12 17v4 M7 21h10', up: 'M12 20V4 M5 11l7-7 7 7',
  refresh: 'M20 10a8 8 0 1 0 0 6 M20 3v7h-7', folder: 'M2 6h7l2 2h11v12H2z',
  file: 'M5 2h9l5 5v15H5z M14 2v6h5', terminal: 'M4 6l6 6-6 6 M13 18h7',
  edit: 'M4 16l-1 5 5-1L21 7l-4-4z M14 6l4 4',
  trash: 'M3 6h18 M9 6V3h6v3 M6 6l1 15h10l1-15', link: 'M6 17L18 5 M8 5h10v10'
}
function el(tag, cls, text) {
  const node = document.createElement(tag)
  if (cls) node.className = cls
  if (text !== undefined) node.textContent = text
  return node
}
function icon(name) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg')
  for (const [key,val] of Object.entries({viewBox:'0 0 24 24',fill:'none',stroke:'currentColor',
    'stroke-width':'1.65','stroke-linecap':'round','stroke-linejoin':'round',class:'glyph','aria-hidden':'true'})) svg.setAttribute(key,val)
  const p = document.createElementNS(svg.namespaceURI, 'path')
  p.setAttribute('d', icons[name]); svg.append(p)
  return svg
}

function btn(text, fn, cls, glyph, label) {
  const b = el('button', cls)
  b.type = 'button'
  if (glyph) b.append(icon(glyph))
  if (text) b.append(el('span', '', text))
  if (label) { b.title = label; b.setAttribute('aria-label', label) }
  b.onclick = fn
  return b
}
function createWorkspace(window,key,hub) {
  const document=window.document
  const $=id=>document.getElementById(id)
  const api={...native,
    pick:(type,path)=>native.pick(type,path,key),
    dragOut:(id,src,job)=>native.dragOut(id,src,job,key)
  }
  document.querySelectorAll('[data-icon]').forEach(node => node.replaceWith(icon(node.dataset.icon)))
  let profiles = [], active = null, editId, loginProfile, loginTab, toastTimer
  const tabs = new Map()
  const form = $('profileForm'), fields = form.elements
  const message = err => String(err?.message || err).replace(/^Error invoking remote method '[^']+': (?:Error: )?/, '')
  function toast(text) {
    $('toast').textContent = text; $('toast').hidden = false
    clearTimeout(toastTimer); toastTimer = setTimeout(() => { $('toast').hidden = true }, 4800)
  }
  window.addEventListener('unhandledrejection', event => { event.preventDefault(); toast(message(event.reason)) })
  const address = p => (p.user ? p.user + '@' : '') + (p.host.includes(':') ? '[' + p.host + ']' : p.host) + ':' + p.port
  async function confirmAction(title, body, yes) {
    const d = $('confirm')
    $('confirmTitle').textContent = title; $('confirmBody').textContent = body; $('confirmYes').textContent = yes
    d.returnValue = ''; d.showModal()
    return new Promise(resolve => d.addEventListener('close', () => resolve(d.returnValue === 'yes'), { once: true }))
  }
  async function loadProfiles() {
    const list=await api.library()
    for (const w of hub.desks.values()) w.setProfiles(list)
  }
  function profileRow(p,folderPath) {
    const row = el('div', 'profile'), tile = el('div', 'tile'), info = el('div', 'profileInfo')
    tile.append(icon('server')); info.append(el('div','profileName',p.name), el('div','hostline',address(p)))
    row.append(tile, info, btn('연결', () => askConnect(p), '', 'terminal'),
      btn('', () => editor(p), 'icon','edit','세션 편집'), btn('', async () => {
        if (await confirmAction('세션 삭제', '보관함에서 ‘' + p.name + '’ 세션을 삭제할까요?', '삭제')) {
          await api.remove(p.id); await loadProfiles()
        }
      },'icon','trash','세션 삭제'))
    if (folderPath) info.append(el('div','folderPath',folderPath))
    row.ondblclick=e=>{if (!e.target.closest('button')) askConnect(p)}
    return row
  }
  function authFields() {
    const key = fields.auth.value === 'key'
    $('keyRow').hidden = !key; fields.keyFile.required = key
    $('secretLabel').textContent = key ? '키 암호 (선택)' : '비밀번호'
  }
  function editor(p) {
    editId = p?.id; form.reset()
    for (const name of ['name','host','user','keyFile']) fields[name].value = p?.[name] || ''
    libraryView.chooseFolder(fields.folderId,p ? p.folderId : libraryView.currentFolder())
    fields.port.value = p?.port || 22; fields.auth.value = p?.auth || 'password'
    fields.remember.checked = p?.autoRemember!==false
    fields.monitor.checked = p?.monitor!==false
    $('hostKeyRow').hidden = !p?.hostKey; $('hostKeyText').textContent = p?.hostKey || ''
    fields.password.placeholder = p?.remembered ? '저장된 암호 사용' : '접속할 때 입력 가능'
    $('editTitle').textContent = p ? '세션 편집' : '새 세션'
    $('formError').hidden = true; authFields(); $('editor').showModal(); fields.name.focus()
  }
  $('new').onclick = $('sideAdd').onclick = () => editor()
  fields.auth.onchange = authFields
  $('pickKey').onclick = async () => { const [file] = await api.pick('key'); if (file) fields.keyFile.value = file }
  $('forgetHostKey').onclick = async () => {
    const p = profiles.find(p => p.id === editId)
    if (!p?.hostKey || !await confirmAction('저장된 서버 키 삭제',
      p.host + ':' + p.port + '의 저장된 지문을 삭제할까요? 다음 연결 때 서버가 보내는 새 지문을 다시 확인해야 합니다. 서버 키를 교체한 사실을 관리자에게 확인한 경우에만 삭제하세요.', '삭제')) return
    await api.forgetHostKey(p.id); await loadProfiles()
    $('hostKeyRow').hidden = true
    toast('저장된 서버 키를 삭제했습니다. 다음 연결 때 새 지문을 확인합니다.')
  }
  document.querySelectorAll('.dismiss').forEach(b => b.onclick = () => b.closest('dialog').close())
  $('editor').addEventListener('close', () => { fields.password.value = '' })
  $('credential').addEventListener('close', () => { $('loginSecret').value = '' })
  form.onsubmit = async event => {
    event.preventDefault()
    const connectAfter = event.submitter?.value === 'connect'
    const input = Object.fromEntries(new FormData(form))
    input.remember = fields.remember.checked; input.monitor = fields.monitor.checked; input.id = editId; input.verifyOnConnect=connectAfter
    const buttons = [...form.querySelectorAll('button[type=submit]')]
    buttons.forEach(b => b.disabled = true)
    try {
      const p = await api.save(input)
      await loadProfiles(); $('editor').close()
      if (connectAfter) {
        if (!input.password && !p.remembered && p.auth === 'password') askConnect(p)
        else {
          const remember=input.password || !p.remembered ? input.remember : undefined
          start(p,input.password || undefined,remember)
        }
      }
    } catch (err) { $('formError').textContent = message(err); $('formError').hidden = false }
    finally { buttons.forEach(b => b.disabled = false) }
  }
  function askConnect(p,tab=null,forcePrompt=false) {
    if (!p.user) { editor(p); fields.user.focus(); return }
    if (!forcePrompt && (p.remembered || p.keyUnlocked)) return tab?connectTab(tab,undefined):start(p,undefined)
    if ($('credential').open) return
    loginTab=tab
    $('loginRemember').checked=p.autoRemember!==false
    loginProfile = p
    $('loginHost').textContent = p.name + ' · ' + address(p)
    $('loginLabel').textContent = p.auth === 'key' ? '키 암호 (암호 없는 키는 비워 두세요)' : '비밀번호'
    $('loginSecret').value = ''; $('credential').showModal(); $('loginSecret').focus()
  }
  $('loginForm').onsubmit = event => {
    event.preventDefault()
    const secret = $('loginSecret').value
    const remember=$('loginRemember').checked
    $('credential').close()
    if (loginTab) connectTab(loginTab,secret,remember)
    else start(loginProfile,secret,remember)
  }

  const labels = { waiting:'로그인 필요', connecting:'연결 중', ready:'연결됨', closed:'연결 종료' }
  function renderTabs() {
    const bar = $('tabs'); bar.replaceChildren()
    $('homeNav').classList.toggle('active', !active); $('homeTab').classList.toggle('active', !active)
    let count = 0
    for (const t of tabs.values()) {
      if (t.status === 'ready') count++
      const wrap = el('div','sessionTab' + (t === active ? ' active' : ''))
      const button = btn(t.profile.name + '  ·  ' + t.number, () => selectTab(t), '', 'terminal', address(t.profile))
      button.lastChild.className = 'tabname'
      wrap.dataset.tab=t.id
      button.onpointerdown=e=>hub.startDrag(t,e,desk)
      wrap.append(button, btn('×',() => closeTab(t),'icon',null,'탭 닫기')); bar.append(wrap)
    }
    desk.tools.updateBatch()
    desk.shortcuts?.refreshQuick()
    $('connectionCount').textContent = '활성 연결 ' + count + '개'
  }
  function selectTab(t,focus=true,index) {
    if (t && !tabs.has(t.id)) return
    active = t
    $('library').hidden = !!t; $('workspace').hidden = !t
    if (t) layout.place(t,index)
    renderTabs()
    desk.tools.showMonitor(t)
    if (!t) return
    $('workName').textContent=t.profile.name; $('workAddress').textContent=address(t.profile)
    $('workStatus').textContent=labels[t.status]; $('reconnect').hidden=!['waiting','closed'].includes(t.status)
    $('reconnect').textContent=t.status==='waiting'?'로그인':'다시 연결'
    $('filesColumn').hidden=t.folded; $('fileSplit').hidden=t.folded
    $('toggleFiles').setAttribute('aria-expanded',String(!t.folded))
    $('toggleFiles').textContent=t.folded?'파일 창 열기':'파일 창 접기'
    desk.tools.drawRemote(t); drawJobs(t)
    if (focus) window.requestAnimationFrame(()=>{if(active===t && t.owner===desk){layout.fit();t.term.focus()}})
  }
  $('homeNav').onclick = $('homeTab').onclick = () => selectTab(null)
  async function closeTab(t) {
    if (t.status !== 'closed' && !await confirmAction('탭 닫기', '‘' + t.profile.name + '’의 연결과 진행 중인 전송을 종료할까요?', '탭 닫기')) return
    discardTab(t)
  }
  function release(t) {
    tabs.delete(t.id)
    t.stopClipboard?.()
    t.box.remove()
    layout.remove(t)
    if (active===t) selectTab(layout.slots.find(Boolean) || [...tabs.values()].at(-1) || null,false)
    else renderTabs()
  }
  function discardTab(t, keepWindow=false) {
    hub.sessions.delete(t.id)
    for (const d of hub.desks.values()) d.tools.batchTargets.delete(t.id)
    release(t); t.owner=null
    api.disconnect(t.id).catch(()=>{})
    t.term.dispose()
    hub.changed()
    if (!keepWindow && !tabs.size && key!=='main') hub.closeDesk(key)
  }
  $('closeTab').onclick = () => closeTab(active)
  $('reconnect').onclick = () => {
    const t = active, p = profiles.find(p => p.id === t.profile.id)
    if (!p) return toast('삭제된 세션입니다. 보관함에서 새 세션을 만드세요.')
    if (t.status==='waiting') {askConnect(p,t); return}
    const retryAuth=/인증|passphrase|private key|decrypt/i.test(t.remote.error || '')
    discardTab(t,true); askConnect(p,null,retryAuth)
  }
  $('toggleFiles').onclick = () => { active.folded = !active.folded; selectTab(active) }

  function createTab(profile) {
    const id = crypto.randomUUID(), box = el('div','terminalbox')
    const term = new Terminal({fontFamily:'"Cascadia Mono", Consolas, Pretendard, monospace',fontSize:14,
      cursorBlink:true,scrollback:6000,theme:{background:'#1c1d1c',foreground:'#ebe9e1',cursor:'#dbbf8b',selectionBackground:'#565245'}})
    const fit = new FitAddon.FitAddon()
    const t = {id, profile, term, fit, box, status:'waiting', jobs:[], folded:false,
      owner:desk, number:++hub.serial, remote:{seq:0}, queue:Promise.resolve()}
    tabs.set(id,t); hub.sessions.set(id,t); $('terminalArea').append(box)
    $('workspace').hidden = false; $('library').hidden = true
    term.loadAddon(fit); selectTab(t,false); term.open(box); fit.fit(); term.focus()
    installTerminalClipboard(t,api)
    term.onData(data => { if (t.status === 'ready') api.input(id,data).catch(() => {}) })
    term.onResize(({cols,rows}) => { if (t.status === 'ready') api.resize(id,cols,rows).catch(() => {}) })
    term.attachCustomKeyEventHandler(event => {
      if (event.type === 'keydown' && event.ctrlKey && event.shiftKey && event.code === 'KeyC' && term.hasSelection()) {
        api.clipboardWrite(term.getSelection()).catch(err=>t.owner?.notify(err)); return false
      }
      return true
    })
    return t
  }
  function start(profile,password,remember) {
    const t=createTab(profile)
    connectTab(t,password,remember)
    return t
  }
  async function connectTab(t,password,remember) {
    if (!t.owner || t.status!=='waiting') return
    t.status='connecting'
    if (t.owner.active===t) t.owner.selectTab(t,false)
    try { await api.connect({id:t.id,profileId:t.profile.id,password,remember,windowKey:t.owner.key,cols:t.term.cols,rows:t.term.rows}) }
    catch (err) { t.owner?.closed(t,message(err)) }
  }
  function closed(t, reason) {
    if (!tabs.has(t.id)) return
    t.status = 'closed'
    for (const d of hub.desks.values()) d.tools.batchTargets.delete(t.id)
    // Server-provided failure text belongs to the UI, never the terminal parser.
    t.remote.error = reason
    t.term.writeln('\r\n\x1b[38;5;244m[연결 종료]\x1b[0m')
    if (active === t) { selectTab(t,false); toast(reason) }
    hub.changed()
  }
  function event(t,type,data) {
    if (type==='notice') toast(data)
    if (type==='output') t.term.write(new Uint8Array(data))
    if (type==='ready') {
      t.status='ready'
      api.resize(t.id,t.term.cols,t.term.rows).catch(()=>{})
      if (active===t) selectTab(t,false)
      hub.changed()
      desk.tools.refreshRemote(t,t.initialDir || '.')
    }
    if (type==='closed') closed(t,data)
    if (type==='progress') {
      const job=t.jobs.find(j=>j.id===data.job)
      if (job) { job.detail=bytes(data.bytes)+' / '+bytes(data.total); if (active===t) drawJobs(t) }
    }
  }
  function bytes(n) {
    const units = ['B','KiB','MiB','GiB','TiB','PiB']
    let index = 0
    while (n >= 1024 && index < units.length - 1) { n /= 1024; index++ }
    return n.toFixed(index ? 1 : 0) + ' ' + units[index]
  }
  function drawJobs(t) {
    const j = t.jobs.find(job => job.state === '전송 중') || t.jobs[0]
    $('transferText').textContent = j ? [j.dir,j.name,j.state,j.detail].filter(Boolean).join(' · ') : '전송 대기'
    if (!$('history').open) return
    $('jobs').replaceChildren()
    for (const job of t.jobs) {
      const row = el('div','job',job.dir + ' · ' + job.name)
      row.append(el('small','',job.state + '  ' + job.detail)); $('jobs').append(row)
    }
    if (!t.jobs.length) $('jobs').append(el('div','hint','이 탭에서 전송한 파일이 없습니다.'))
  }
  $('transferLog').onclick = () => { $('history').showModal(); drawJobs(active) }
  const desk={
    key,window,$,api,hub,el,btn,icon,bytes,toast,message,address,labels,drawJobs,tabs,selectTab,release,event,closed,
    get active(){return active}, get profiles(){return profiles}, reload:loadProfiles,askConnect,createTab,connectTab,confirmAction,
    notify(err){toast(message(err))},
    setProfiles(data){profiles=data.sessions;libraryView.update(data);desk.shortcuts.update(data)},
    filesChanged(t){if(active===t) desk.tools.drawRemote(t)},
    jobsChanged(t){if(active===t) drawJobs(t)},
    renderTabs
  }
  const layout=new TerminalLayout(window,tabs,(t,focus)=>{if(active!==t) selectTab(t,focus)},(t,e)=>hub.startDrag(t,e,desk))
  desk.layout=layout
  const libraryView=setupLibrary({window,key,$,api,el,icon,btn,profileRow,askConnect,address,
    reload:loadProfiles,home:()=>selectTab(null),confirmAction,toast,message})
  hub.desks.set(key,desk)
  desk.tools=setupWorkspaceTools(window,desk)
  desk.shortcuts=setupShortcuts(desk)
  $('paneMode').onchange=e=>{layout.setMode(e.target.value,active);if(active) active.term.focus()}
  $('detachTab').onclick=()=>{if(active) hub.detach(active)}
  $('dockTab').hidden=key==='main'
  $('dockTab').onclick=()=>{if(active) hub.move(active,hub.desks.get('main'))}
  loadProfiles().catch(desk.notify)
  return desk
}

