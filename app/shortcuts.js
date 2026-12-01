'use strict'

async function captureWorkspace(desk) {
  const geometry=await desk.api.workspaceGeometry()
  return [...desk.hub.desks.values()].filter(d=>d.tabs.size || d.key==='main').map(d=>{
    const tabs=[...d.tabs.values()], layout=d.layout
    const {x,y,width,height,maximized,focused}=geometry.find(w=>w.key===d.key)
    return {
      main:d.key==='main',bounds:{x,y,width,height,maximized},focused,
      tabs:tabs.map(t=>({profileId:t.profile.id,folded:t.folded,dir:t.remote.data?.current || t.initialDir || '.'})),
      active:tabs.indexOf(d.active),slots:layout.slots.map(t=>tabs.indexOf(t)),cursor:layout.cursor,
      mode:layout.mode,ratios:layout.grips.map(g=>Number(g.getAttribute('aria-valuenow'))),
      panels:{sideOpen:!d.$('sidebar').hidden,sideWidth:Number(d.$('sidebarSplit').getAttribute('aria-valuenow')),
        fileWidth:Number(d.$('fileSplit').getAttribute('aria-valuenow'))}
    }
  })
}

async function openPreset(desk,preset) {
  const {api,hub}=desk, root=hub.desks.get('main')
  const data=await api.library(), profiles=new Map(data.sessions.map(p=>[p.id,p]))
  let missing=0, waiting=0, focus
  for (const saved of preset.windows) {
    const entries=saved.tabs.map(t=>profiles.get(t.profileId))
    missing+=entries.filter(p=>!p).length
    if (!entries.some(Boolean) && (!saved.main || root.tabs.size || saved.tabs.length)) continue
    const dest=saved.main && !root.tabs.size ? root : hub.openDesk(preset.name,saved.bounds)
    await api.placeWorkspace(dest.key,saved.bounds)
    dest.tools.restorePanels(saved.panels)
    const tabs=entries.map((profile,i)=>{
      if (!profile) return null
      const t=dest.createTab(profile)
      t.folded=saved.tabs[i].folded; t.initialDir=saved.tabs[i].dir
      return t
    })
    dest.$('paneMode').value=saved.mode
    dest.layout.restore(saved,tabs)
    const active=saved.active<0?null:tabs[saved.active] || dest.layout.slots.find(Boolean) || tabs.find(Boolean)
    dest.selectTab(active || null,false)
    for (const t of tabs.filter(Boolean)) {
      if (t.profile.user && (t.profile.remembered || t.profile.keyUnlocked)) dest.connectTab(t,undefined)
      else waiting++
    }
    if (saved.focused || !focus) focus=dest
  }
  if (focus) {
    await api.focusWorkspace(focus.key)
    focus.active?.term.focus()
  }
  if (waiting || missing) (focus || desk).toast('로그인 필요 '+waiting+'개 · 삭제된 세션 '+missing+'개 건너뜀')
}

function setupShortcuts(desk) {
  const {window,$,api,hub,el,btn,toast,address}=desk
  let presets=[], favorites={}, matches=[], cursor=0, saving=false

  function quickResults() {
    const q=$('quickSearch').value.trim().toLowerCase()
    const live=[...hub.sessions.values()].filter(t=>t.owner && t.status!=='closed')
    const open=new Set(live.map(t=>t.profile.id))
    const all=live.map(t=>({p:t.profile,t})).concat(desk.profiles.filter(p=>!open.has(p.id)).map(p=>({p})))
    matches=all.filter(({p})=>(p.name+' '+address(p)).toLowerCase().includes(q))
    cursor=0
    const list=$('quickList')
    list.replaceChildren()
    matches.forEach(({p,t},i)=>{
      const row=btn('',()=>activate(i),'switchResult')
      const label=el('span')
      label.append(el('strong','',p.name),el('small','',address(p)))
      row.append(label,el('small','',t?'열린 탭 · '+t.number:'새 연결'))
      list.append(row)
    })
    if (!matches.length) list.append(el('p','hint','일치하는 세션이 없습니다.'))
    highlight()
  }
  function highlight() {
    Array.from($('quickList').children).forEach((node,i)=>node.classList.toggle('current',i===cursor && !!matches.length))
    $('quickList').children[cursor]?.scrollIntoView({block:'nearest'})
  }
  async function activate(i) {
    const entry=matches[i]
    if (!entry) return
    $('quickDialog').close()
    if (entry.t?.owner && entry.t.status!=='closed') {
      const d=entry.t.owner
      await api.focusWorkspace(d.key); d.selectTab(entry.t)
    } else desk.askConnect(entry.p)
  }
  function quickOpen() {
    if(window.document.querySelector('dialog[open]')) return
    $('quickSearch').value=''; $('quickDialog').showModal(); quickResults(); $('quickSearch').focus()
  }
  $('quickOpen').onclick=quickOpen
  window.addEventListener('keydown',e=>{
    if(e.ctrlKey && !e.altKey && !e.shiftKey && e.code==='KeyP'){
      e.preventDefault(); e.stopImmediatePropagation()
      if(!e.repeat) quickOpen()
    }
  },true)
  $('quickSearch').oninput=quickResults
  $('quickSearch').onkeydown=e=>{
    if (e.key==='Enter' && !e.isComposing) {e.preventDefault();activate(cursor)}
    else if (matches.length && ['ArrowDown','ArrowUp'].includes(e.key)) {
      e.preventDefault();cursor=(cursor+(e.key==='ArrowDown'?1:-1)+matches.length)%matches.length;highlight()
    }
  }

  function drawPresets() {
    const list=$('presetList'); list.replaceChildren()
    for (const p of presets) {
      const row=el('div','savedRow'), info=el('span')
      info.append(el('strong','',p.name),el('small','',p.windows.length+'개 창 · '+p.windows.reduce((n,w)=>n+w.tabs.length,0)+'개 탭'))
      row.append(info,btn('열기',async()=>{
        if (hub.restoring) return
        hub.restoring=true; $('presetDialog').close()
        try { await openPreset(desk,p) } catch(err) {desk.notify(err)} finally {hub.restoring=false}
      }),btn('',async()=>{
        if (!await desk.confirmAction('프리셋 삭제','‘'+p.name+'’ 프리셋을 삭제할까요?','삭제')) return
        await api.removePreset(p.id); await desk.reload()
      },'icon','trash','프리셋 삭제'))
      list.append(row)
    }
    if (!presets.length) list.append(el('p','hint','저장된 프리셋이 없습니다.'))
    $('presetForm').querySelector('button').disabled=saving || !hub.sessions.size
  }
  $('presetsOpen').onclick=()=>{
    $('presetError').textContent=''; drawPresets(); $('presetDialog').showModal()
  }
  $('presetForm').onsubmit=async e=>{
    e.preventDefault()
    if (saving) return
    saving=true;drawPresets()
    try {
      await api.savePreset(e.target.elements.presetName.value,await captureWorkspace(desk))
      await desk.reload(); e.target.reset(); $('presetDialog').close(); toast('작업공간을 저장했습니다.')
    } catch(err){$('presetError').textContent=desk.message(err)}
    finally{saving=false;drawPresets()}
  }

  const serverKey=p=>JSON.stringify([p.host.toLowerCase(),p.port,p.user])
  function drawFavorite(t) {
    const paths=favorites[serverKey(t.profile)] || [], path=t.remote.data?.current
    const pinned=paths.includes(path), toggle=$('favoriteToggle')
    toggle.textContent=pinned?'★':'☆'; toggle.setAttribute('aria-pressed',String(pinned))
    toggle.title=pinned?'현재 경로 즐겨찾기 해제':'현재 경로 즐겨찾기 추가'
    toggle.disabled=t.status!=='ready' || !path || t.remote.pending || !!t.remote.error
    $('favoriteOpen').disabled=t.status!=='ready'
    if (!$('favoriteDialog').open) return
    $('favoriteServer').textContent=address(t.profile)
    const list=$('favoriteList'); list.replaceChildren()
    for (const dir of paths) {
      const row=el('div','savedRow')
      row.append(btn(dir,()=>{
        $('favoriteDialog').close()
        if (desk.active===t) desk.tools.refreshRemote(t,dir)
      },'jumpPath'),btn('',()=>setFavorite(t,dir,false),'icon','trash','즐겨찾기 삭제'))
      list.append(row)
    }
    if (!paths.length) list.append(el('p','hint','원격 경로 옆의 ☆를 눌러 현재 폴더를 저장하세요.'))
  }
  async function setFavorite(t,path,on) {
    await api.setFavorite({host:t.profile.host,port:t.profile.port,user:t.profile.user},path,on)
    await desk.reload()
  }
  $('favoriteOpen').onclick=()=>{if(desk.active){$('favoriteDialog').showModal();drawFavorite(desk.active)}}
  $('favoriteToggle').onclick=()=>{
    const t=desk.active, path=t?.remote.data?.current
    if (path) setFavorite(t,path,!(favorites[serverKey(t.profile)] || []).includes(path))
  }
  return {drawFavorite,refreshQuick(){if ($('quickDialog').open) quickResults()},update(data){
    presets=data.presets;favorites=data.favorites
    if ($('presetDialog').open) drawPresets()
    if ($('quickDialog').open) quickResults()
    if (desk.active) drawFavorite(desk.active)
  }}
}
