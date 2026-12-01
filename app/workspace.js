'use strict'

function setupWorkspaceTools(window,ctx) {
  const {api,hub,$,el,btn,icon,bytes,toast,message,address,labels,drawJobs}=ctx
  const document=window.document
  let downloadDir = localStorage.getItem('download-folder') || ''
  const batchTargets = new Set()
  let batchOpen = false, sending = false

  function permissions(mode) {
    if (!Number.isInteger(mode)) return '—'
    let value = ''
    for (const [shift,special,on,off] of [[6,0o4000,'s','S'],[3,0o2000,'s','S'],[0,0o1000,'t','T']]) {
      const bits = mode >> shift
      value += (bits & 4 ? 'r' : '-') + (bits & 2 ? 'w' : '-')
      value += mode & special ? (bits & 1 ? on : off) : (bits & 1 ? 'x' : '-')
    }
    return value
  }
  const dateFormat = new Intl.DateTimeFormat('sv-SE',{year:'numeric',month:'2-digit',day:'2-digit',hour:'2-digit',minute:'2-digit'})
  async function refreshRemote(t,dir) {
    if (t?.status !== 'ready') return
    const pane = t.remote, seq = ++pane.seq
    pane.pending = true; pane.error = ''
    t.owner?.filesChanged(t)
    try {
      const data = await api.remote(t.id,dir)
      if (seq === pane.seq && t.status === 'ready') pane.data = data
    } catch (err) {
      if (seq === pane.seq && t.status === 'ready') pane.error = message(err)
    } finally {
      if (seq === pane.seq) {
        pane.pending = false
        t.owner?.filesChanged(t)
      }
    }
  }
  function drawRemote(t) {
    const {data,pending,error} = t.remote, list = $('remoteList')
    list.replaceChildren()
    ctx.shortcuts?.drawFavorite(t)
    $('remotePath').value = data?.current || ''
    const ready = t.status === 'ready'
    $('remotePath').disabled = $('remoteRefresh').disabled = !ready
    $('remoteUp').disabled = !ready || pending || !data || data.parent === data.current
    $('pickUpload').disabled = $('pickFolder').disabled = !ready || pending || !data
    if (error) list.append(el('div','hint',error))
    if (!ready || pending || !data) {
      if (!error) list.append(el('div','hint',pending ? '폴더를 읽는 중…' : '연결 후 파일을 표시합니다.'))
      return
    }
    if (!data.entries.length) list.append(el('div','hint','빈 폴더입니다. 탐색기에서 파일이나 폴더를 끌어 놓으세요.'))
    const entries = [...data.entries].sort((a,b) => Number(b.dir)-Number(a.dir) || a.name.localeCompare(b.name,'ko',{numeric:true}))
    const frag = document.createDocumentFragment()
    for (const item of entries) {
      const row = el('div','columns fileRow'), name = el('span','filename')
      name.append(icon(item.dir ? 'folder' : item.link ? 'link' : 'file'),el('span','',item.name))
      name.title = item.name
      const perm = el('code','',permissions(item.mode))
      if (Number.isInteger(item.mode)) perm.title = (item.mode & 0o7777).toString(8).padStart(4,'0')
      row.append(name,perm,el('time','',Number.isFinite(item.mtime) ? dateFormat.format(item.mtime*1000) : '—'),el('code','size',item.file ? bytes(item.size) : '—'))
      if (item.dir) {
        row.tabIndex = 0
        row.ondblclick = e => { if (!e.target.closest('button')) refreshRemote(t,item.path) }
        row.onkeydown = e => { if (e.key === 'Enter' && e.target === row) refreshRemote(t,item.path) }
      }
      if (item.dir || item.file) {
        row.append(btn('',()=>queueFiles(t,'download',[item.path],downloadDir),'icon','down',item.name+' 다운로드'))
        row.draggable = true
        row.title = '바탕화면이나 탐색기 폴더로 끌어 다운로드'
        row.ondragstart = e => {
          e.preventDefault()
          downloadByDrag(t,item)
        }
      }
      frag.append(row)
    }
    list.append(frag)
  }
  async function downloadByDrag(t,item) {
    const j = {id:crypto.randomUUID(),name:item.name,dir:'다운로드',state:'드래그 중',detail:''}
    t.jobs.unshift(j)
    drawJobs(t)
    try {
      const result = await api.dragOut(t.id,item.path,j.id)
      j.state = result.canceled ? '취소' : '완료'
      if (result.skipped) j.detail = '링크·특수 항목 '+result.skipped+'개 제외'
    } catch (err) {
      j.state = '실패'; j.detail = message(err)
      if (t.owner?.active === t) t.owner.toast(j.detail)
    }
    t.owner?.jobsChanged(t)
  }
  function bindDrop(id,accept,receive) {
    const zone = $(id)
    zone.ondragover = e => {
      if (accept(e)) { e.preventDefault(); e.dataTransfer.dropEffect = 'copy'; zone.classList.add('drag') }
    }
    zone.ondragleave = e => { if (!zone.contains(e.relatedTarget)) zone.classList.remove('drag') }
    zone.ondrop = e => {
      e.preventDefault()
      try { if (accept(e)) receive(e) } finally { zone.classList.remove('drag') }
    }
  }
  bindDrop('remotePane',e => ctx.active?.status === 'ready' && !ctx.active.remote.pending && ctx.active.remote.data &&
    e.dataTransfer.types.includes('Files'), e => {
    const paths = Array.from(e.dataTransfer.files,file => api.filePath(file)).filter(Boolean)
    queueFiles(ctx.active,'upload',paths,ctx.active.remote.data.current)
  })
  window.addEventListener('dragover',e => e.preventDefault())
  window.addEventListener('drop',e => e.preventDefault())

  function displayDownloadDir() {
    $('downloadPath').textContent = downloadDir
    $('downloadPath').title = downloadDir
  }
  $('chooseDownload').onclick = async () => {
    const [dir] = await api.pick('folder',downloadDir)
    if (dir) { downloadDir = dir; localStorage.setItem('download-folder',dir); displayDownloadDir() }
  }
  $('remoteRefresh').onclick = () => refreshRemote(ctx.active,ctx.active.remote.data?.current || '.')
  $('remoteUp').onclick = () => refreshRemote(ctx.active,ctx.active.remote.data.parent)
  $('remotePath').onkeydown = e => { if (e.key==='Enter' && e.target.value) refreshRemote(ctx.active,e.target.value) }
  async function pickUpload(type) {
    const t = ctx.active, dest = t.remote.data?.current
    const paths = await api.pick(type)
    queueFiles(t,'upload',paths,dest)
  }
  $('pickUpload').onclick = () => pickUpload('files')
  $('pickFolder').onclick = () => pickUpload('folder')

  function queueFiles(t,direction,paths,dest) {
    if (!dest || t.status !== 'ready') return
    for (const src of paths) {
      const upload = direction === 'upload'
      const j = { id:crypto.randomUUID(),name:src.split(upload ? /[\\/]/ : '/').at(-1),dir:upload?'업로드':'다운로드',state:'대기',detail:'' }
      t.jobs.unshift(j)
      t.queue = t.queue.then(async () => {
        try {
          if (t.status !== 'ready') throw Error('연결이 종료되었습니다.')
          j.state = '전송 중'
          t.owner?.jobsChanged(t)
          const result = await api.transfer(t.id,direction,src,dest,j.id)
          j.state = '완료'
          if (result.folders) j.detail = '파일 '+result.files+'개, 폴더 '+result.folders+'개'+(result.skipped ? ', 링크·특수 항목 '+result.skipped+'개 제외' : '')
          if (upload && t.remote.data?.current === dest && !t.remote.pending) await refreshRemote(t,dest)
        } catch (err) {
          j.state = '실패'; j.detail = message(err)
          if (t.owner?.active === t) t.owner.toast(j.name + ' · ' + j.detail)
        }
        t.owner?.jobsChanged(t)
      })
    }
    t.owner?.jobsChanged(t)
  }

  function updateBatch() {
    const ready = [...hub.sessions.values()].filter(t => t.status === 'ready')
    $('batchToggle').disabled = ready.length < 2 && !batchOpen
    $('batchToggle').setAttribute('aria-expanded',String(batchOpen))
    $('batchForm').hidden = !batchOpen
    $('targetPicker').textContent = '대상 선택 ('+batchTargets.size+')'
    $('sendBatch').disabled = sending || !batchTargets.size || !$('batchCommand').value.trim()
    if ($('targetDialog').open) showTargets()
  }
  function showTargets() {
    const list = $('targets')
    list.replaceChildren()
    for (const t of hub.sessions.values()) {
      if (t.status !== 'ready') continue
      const row = el('label','target'), cb = document.createElement('input')
      cb.type = 'checkbox'; cb.checked = batchTargets.has(t.id)
      cb.onchange = () => { if (cb.checked) batchTargets.add(t.id); else batchTargets.delete(t.id); updateBatch() }
      const info = el('span'); info.append(el('strong','',t.profile.name+' · '+t.number),el('code','',address(t.profile)))
      row.append(cb,info); list.append(row)
    }
  }
  $('targetPicker').onclick = () => { showTargets(); $('targetDialog').showModal() }
  $('selectAll').onclick = () => {
    const ready = [...hub.sessions.values()].filter(t=>t.status==='ready')
    if (batchTargets.size === ready.length) batchTargets.clear()
    else for (const t of ready) batchTargets.add(t.id)
    updateBatch()
  }
  $('batchToggle').onclick = () => {
    batchOpen = !batchOpen
    updateBatch()
    if (batchOpen && !batchTargets.size) $('targetPicker').click()
    else if (batchOpen) $('batchCommand').focus()
  }
  $('targetDialog').addEventListener('close',()=> $('batchCommand').focus())
  $('batchCommand').oninput = updateBatch
  $('batchForm').onsubmit = async e => {
    e.preventDefault()
    const cmd = $('batchCommand').value
    if (!cmd.trim() || !batchTargets.size || sending) return
    const targets = [...batchTargets].map(id=>hub.sessions.get(id)).filter(Boolean)
    sending = true; updateBatch()
    try {
      const results = await Promise.allSettled(targets.map(t=>api.input(t.id,cmd+'\r')))
      const failed = targets.filter((_,i)=>results[i].status==='rejected')
      if ($('batchCommand').value === cmd) $('batchCommand').value = ''
      toast((targets.length-failed.length)+'개 세션에 전송했습니다.'+(failed.length?' 실패: '+failed.map(t=>t.profile.name+' · '+t.number).join(', '):''))
    } finally { sending = false; updateBatch(); $('batchCommand').focus() }
  }

  function drawMetrics(t) {
    const m = t.sample || {}, root = $('metrics')
    root.replaceChildren()
    const off = !monitorOn(t)
    $('monitorState').textContent = t.status !== 'ready' ? labels[t.status] : off ? '꺼짐' : m.unavailable ? '조회 불가' : !t.sample ? '측정 중' : '실시간'
    const capacity = pair => pair ? bytes(pair[0])+' / '+bytes(pair[1]) : '—'
    const percent = pair => pair?.[1] ? pair[0]*100/pair[1] : null
    for (const [label,value,level] of [
      ['CPU',m.cpu == null ? '—' : m.cpu+'%',m.cpu],
      ['메모리',capacity(m.memory),percent(m.memory)],
      ['디스크',capacity(m.disk),percent(m.disk)],
      ['네트워크',m.network ? '↓ '+bytes(m.network[0])+'/s  ↑ '+bytes(m.network[1])+'/s' : '—',null]
    ]) {
      const row = el('div','meter'), val = el('span','reading',value)
      row.append(el('span','',label),val)
      if (level != null) {
        const line = el('div','meterline'), fill = el('i')
        fill.style.width = Math.min(100,Math.max(0,level))+'%'; line.append(fill); row.append(line)
      }
      root.append(row)
    }
    root.title = off ? '세션 편집에서 서버 상태 표시를 켜면 측정합니다.' : m.unavailable ? '서버에서 측정값을 읽을 수 없습니다.' : '디스크는 시스템 볼륨, 네트워크는 전체 인터페이스 합계입니다.'
  }
  // The saved session decides, so editing it takes effect on tabs that are already open.
  function monitorOn(t) {
    return (ctx.profiles.find(p => p.id === t.profile.id) || t.profile).monitor !== false
  }
  async function pollMetrics(t) {
    if (t !== ctx.active || t.status !== 'ready' || t.sampling || t.nextSample > Date.now()) return
    if (!monitorOn(t)) {
      if (!t.monitorOff || t.sample) { t.monitorOff = true; t.sample = null; drawMetrics(t) }
      return
    }
    t.monitorOff = false
    t.sampling = true
    try {
      const sample = await api.metrics(t.id)
      t.sample = sample.disabled ? null : sample
    } catch { t.sample = {unavailable:true} }
    finally {
      t.sampling = false; t.nextSample = t.sample?.stopped ? Infinity : Date.now()+(t.sample?.unavailable ? 30000 : 2500)
      if (t.owner?.active === t && t.status === 'ready') t.owner.tools.drawMetrics(t)
    }
  }
  function showMonitor(t) {
    $('monitor').hidden = !t
    if (t) { if (t.status !== 'ready') t.sample = null; drawMetrics(t); pollMetrics(t) }
  }
  window.setInterval(()=>{ if (ctx.active && !document.hidden) pollMetrics(ctx.active) },1000)

  function splitter(id,setting,initial,range,measure,delta,variable) {
    const control = $(id)
    let value = Number(localStorage.getItem(setting)) || initial
    function apply(n,save) {
      const [min,max] = range()
      value = Math.round(Math.min(Math.max(min,n),Math.max(min,max)))
      document.body.style.setProperty(variable,value+'px')
      for (const [attr,val] of [['min',min],['max',Math.max(min,max)],['now',value]]) control.setAttribute('aria-value'+attr,val)
      if (save) localStorage.setItem(setting,value)
    }
    apply(value,false)
    let origin, start
    control.onpointerdown = e => {
      if (e.button !== 0) return
      e.preventDefault()
      control.focus()
      origin = measure(e); start = value; control.setPointerCapture(e.pointerId); document.body.classList.add('sizing')
    }
    control.onpointermove = e => { if (origin !== undefined) apply(start+delta*(measure(e)-origin),false) }
    control.onlostpointercapture = () => { origin = undefined; apply(value,true); document.body.classList.remove('sizing') }
    control.onkeydown = e => {
      const step = {ArrowUp:-1,ArrowDown:1,ArrowLeft:-1,ArrowRight:1}[e.key]
      if (step) { e.preventDefault(); apply(value+delta*step*12,true) }
    }
    control.ondblclick = () => apply(initial,true)
    new window.ResizeObserver(()=>apply(value,false)).observe(control.id === 'fileSplit' ? document.querySelector('main') : document.body)
    return n=>apply(n,false)
  }
  const resizeSide=splitter('sidebarSplit','sidebar-width',220,()=>[150,Math.min(440,window.innerWidth-530)],e=>e.clientX,1,'--sidebar')
  const resizeFiles=splitter('fileSplit','file-width',460,()=>[220,Math.max(220,document.querySelector('main').clientWidth-245)],e=>e.clientX,-1,'--files')
  const sidebarSetting = ctx.key==='main' ? 'sidebar-closed' : 'sidebar-closed-detached'
  function showSidebar(show) {
    $('sidebar').hidden = $('sidebarSplit').hidden = !show
    const toggle = $('sidebarToggle')
    toggle.setAttribute('aria-expanded',String(show))
    toggle.title = show ? '사이드바 접기' : '사이드바 펼치기'
    toggle.setAttribute('aria-label',toggle.title)
    localStorage.setItem(sidebarSetting,String(!show))
  }
  $('sidebarToggle').onclick = () => showSidebar($('sidebar').hidden)
  showSidebar(localStorage.getItem(sidebarSetting) !== 'true')
  api.downloadDir().then(dir=>{ if (!downloadDir) downloadDir=dir; displayDownloadDir() })
  return {restorePanels(p){showSidebar(p.sideOpen);resizeSide(p.sideWidth);resizeFiles(p.fileWidth)},drawRemote,refreshRemote,showMonitor,drawMetrics,updateBatch,batchTargets}
}
