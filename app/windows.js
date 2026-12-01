'use strict'

// All workspace controllers live in the opener. Moving a terminal reuses its DOM,
// emulator, transfer queue and SSH channel, including when a subwindow closes.
const template=document.body.cloneNode(true)
for (const script of template.querySelectorAll('script')) script.remove()
const desks=new Map(), sessions=new Map()
const hub={desks,sessions,serial:0,changed,move,detach,openDesk,closeDesk,startDrag}
function changed() { for (const d of desks.values()) d.renderTabs() }
function orderTab(desk,t,before) {
  if (before===undefined || before===t.id) return
  const ordered=[...desk.tabs.values()].filter(item=>item!==t)
  const index=ordered.findIndex(item=>item.id===before)
  ordered.splice(index<0 ? ordered.length : index,0,t)
  desk.tabs.clear()
  for (const item of ordered) desk.tabs.set(item.id,item)
}
function move(t,dest,index,before,focus=true,splitMode) {
  if (!t.owner || !dest || dest.closing) return
  const from=t.owner
  if (from!==dest) {
    from.release(t)
    dest.tabs.set(t.id,t)
    t.owner=dest
  }
  orderTab(dest,t,before)
  if (splitMode) {
    dest.$('paneMode').value=splitMode
    dest.layout.setMode(splitMode,dest.active)
    if (dest.active && dest.active!==t) dest.layout.place(dest.active,1-index)
  }
  dest.selectTab(t,focus,index)
  if (focus) native.focusWorkspace(dest.key).catch(dest.notify)
  if (from!==dest && !from.tabs.size && from.key!=='main' && !from.closing) closeDesk(from.key,false)
}
function detach(t,point) {
  try {
    const w=t.owner.window
    const dest=openDesk(t.profile.name,point || {x:w.screenX+55,y:w.screenY+55})
    move(t,dest)
  } catch(err) {t.owner?.notify(err)}
}
function openDesk(title,point) {
  const key='harbor-'+crypto.randomUUID()
  const x=Math.round(point.x), y=Math.round(point.y)
  const child=window.open('about:blank',key,'width=1110,height=720,left='+x+',top='+y)
  if (!child) throw Error('새 창을 열 수 없습니다.')
  try {
    const doc=child.document
    doc.documentElement.lang='ko'
    doc.title=title+' — Harbor SSH'
    for (const link of document.querySelectorAll('link[rel=stylesheet]')) {
      const copy=doc.createElement('link')
      copy.rel='stylesheet'; copy.href=link.href; doc.head.append(copy)
    }
    doc.body.replaceChildren(...Array.from(template.children,n=>doc.importNode(n,true)))
    const dest=createWorkspace(child,key,hub)
    doc.fonts.ready.then(()=>{ if (!child.closed) dest.layout.fit() })
    return dest
  } catch (err) {
    if (desks.has(key)) closeDesk(key)
    else native.releaseWindow(key)
    throw err
  }
}
function closeDesk(key,focus=true) {
  const desk=desks.get(key)
  if (!desk || key==='main' || desk.closing) return
  desk.closing=true
  const root=desks.get('main'), selected=desk.active
  for (const t of [...desk.tabs.values()]) move(t,root,undefined,undefined,false)
  if (selected?.owner===root) root.selectTab(selected,focus)
  desk.layout.observer.disconnect()
  desks.delete(key)
  native.releaseWindow(key).catch(root.notify)
  if (focus) native.focusWorkspace('main').catch(root.notify)
}
function destination(bounds,source,x,y,t) {
  const hits=bounds.filter(b=>x>=b.x && y>=b.y && x<b.x+b.width && y<b.y+b.height)
  const b=hits.find(b=>b.focused) || hits.find(b=>b.key===source.key) || hits[0]
  if (!b) return null
  const desk=desks.get(b.key)
  if (!desk || desk.window.closed) return null
  const node=desk.window.document.elementFromPoint(x-b.x,y-b.y)
  const pane=node?.closest('[data-slot]'), tab=node?.closest('[data-tab]')
  if (pane) {
    if (desk.layout.mode==='one' && desk.active && desk.active!==t) {
      const rect=pane.getBoundingClientRect()
      const fx=(x-b.x-rect.left)/rect.width, fy=(y-b.y-rect.top)/rect.height
      const distances=[fx,1-fx,fy,1-fy], nearest=Math.min(...distances)
      if (nearest<0.24) {
        const edge=distances.indexOf(nearest)
        return {desk,index:edge%2,mode:edge<2?'columns':'rows',edge:['left','right','top','bottom'][edge],mark:pane}
      }
    }
    return {desk,index:Number(pane.dataset.slot),mark:pane}
  }
  if (tab) {
    const rect=tab.getBoundingClientRect()
    const after=x-b.x>rect.left+rect.width/2
    const before=after ? tab.nextElementSibling?.dataset.tab || null : tab.dataset.tab
    return {desk,before,mark:tab,after}
  }
  if (node?.closest('header')) return {desk,before:null,mark:desk.$('tabs'),after:true}
  return {desk}
}

let cancelDrag
function startDrag(t,e,source) {
  if (e.button!==0 || e.isPrimary===false) return
  cancelDrag?.()
  const view=source.window, doc=view.document
  const startX=e.screenX,startY=e.screenY,id=e.pointerId
  let bounds=[], dragging=false, mark=null
  native.windowBounds().then(b=>{bounds=b}).catch(source.notify)
  function clearMark() {
    if (mark) { mark.classList.remove('dropPane','dropBefore','dropAfter'); delete mark.dataset.edge }
    mark=null
  }
  function cleanup() {
    view.removeEventListener('pointermove',motion,true)
    view.removeEventListener('pointerup',up,true)
    view.removeEventListener('pointercancel',cancel,true)
    view.removeEventListener('keydown',key,true)
    if (doc.body.hasPointerCapture(id)) doc.body.releasePointerCapture(id)
    clearMark(); doc.body.classList.remove('movingTab')
    cancelDrag=null
  }
  function cancel(){cleanup()}
  function key(ev){if(ev.key==='Escape'){ev.preventDefault();cleanup()}}
  function motion(ev) {
    if(ev.pointerId!==id) return
    if(!dragging && Math.hypot(ev.screenX-startX,ev.screenY-startY)<5) return
    if(!dragging) {
      dragging=true
      doc.body.setPointerCapture(id)
      doc.body.classList.add('movingTab')
    }
    ev.preventDefault()
    const at=destination(bounds,source,ev.screenX,ev.screenY,t)
    clearMark()
    if(at?.mark) {
      mark=at.mark
      if (at.edge) mark.dataset.edge=at.edge
      mark.classList.add(at.index!==undefined?'dropPane':at.after?'dropAfter':'dropBefore')
    }
  }
  async function up(ev) {
    if(ev.pointerId!==id) return
    const x=ev.screenX,y=ev.screenY
    cleanup()
    if (!dragging || t.owner!==source) return
    ev.preventDefault()
    try {
      const at=destination(await native.windowBounds(),source,x,y,t)
      if (!at) detach(t,{x:x-65,y:y-16})
      else if (at.index!==undefined || at.before!==undefined || at.desk!==source)
        move(t,at.desk,at.index,at.before,true,at.mode)
    } catch(err) { source.notify(err) }
  }
  cancelDrag=cancel
  view.addEventListener('pointermove',motion,true)
  view.addEventListener('pointerup',up,true)
  view.addEventListener('pointercancel',cancel,true)
  view.addEventListener('keydown',key,true)
}
native.onEvent(({id,type,data})=>{
  const t=sessions.get(id)
  if(t?.owner) t.owner.event(t,type,data)
})
native.onWindowClose(key=>closeDesk(key))
const mainDesk=createWorkspace(window,'main',hub)
native.onLibrary(()=>mainDesk.reload().catch(mainDesk.notify))
