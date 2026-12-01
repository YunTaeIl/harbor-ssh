'use strict'

// The slots hold references to live terminals. A tab outside the visible slots
// stays connected in the parking element until it is selected again.
class TerminalLayout {
  constructor(view, tabs, select, drag) {
    this.view = view
    this.tabs = tabs
    this.select = select
    this.grid = view.document.getElementById('terminalArea')
    this.mode = 'one'
    this.slots = [null]
    this.cursor = 0
    this.park = view.document.createElement('div')
    this.park.hidden = true
    this.grid.after(this.park)
    this.panes = Array.from({length:4},(_,i)=>{
      const doc = view.document
      const pane = doc.createElement('section'), title = doc.createElement('button')
      const body = doc.createElement('div'), empty = doc.createElement('span')
      pane.className = 'terminalPane'
      pane.dataset.slot = i
      title.type = 'button'; title.className = 'paneTitle'
      body.className = 'paneBody'
      empty.className = 'emptyPane'; empty.textContent = '세션 탭을 여기에 놓으세요'
      pane.append(title,body,empty); this.grid.append(pane)
      const choose = () => {
        const t = this.slots[i]
        if (t) { this.cursor=i; select(t,false); this.highlight() }
      }
      pane.addEventListener('pointerdown',choose,true)
      pane.addEventListener('focusin',()=>{ if (this.cursor!==i) choose() })
      title.onpointerdown = e=>{ const t=this.slots[i]; if (t) drag(t,e) }
      return {pane,title,body,empty}
    })
    this.grips = ['x','y'].map(axis=>this.makeGrip(axis))
    this.observer = new view.ResizeObserver(()=>this.fit())
    for (const p of this.panes) this.observer.observe(p.body)
    this.paint()
  }
  makeGrip(axis) {
    const vertical=axis==='x', grid=this.grid
    const grip=this.view.document.createElement('div')
    grip.className='gridGrip grip-'+axis
    grip.tabIndex=0; grip.setAttribute('role','separator')
    grip.setAttribute('aria-label',vertical?'터미널 열 너비':'터미널 행 높이')
    grip.setAttribute('aria-orientation',vertical?'vertical':'horizontal')
    let percent=50
    function resize(value) {
      percent=Math.round(Math.max(12,Math.min(88,value)))
      grid.style.setProperty('--split-'+axis,percent+'%')
      grip.setAttribute('aria-valuenow',percent)
    }
    grip.setAttribute('aria-valuemin',12); grip.setAttribute('aria-valuemax',88)
    grip.setPercent=resize
    resize(50)
    grip.onpointerdown=e=>{
      if (e.button!==0) return
      e.preventDefault(); grip.focus(); grip.setPointerCapture(e.pointerId)
    }
    grip.onpointermove=e=>{
      if (!grip.hasPointerCapture(e.pointerId)) return
      const r=grid.getBoundingClientRect()
      resize(vertical ? (e.clientX-r.left)*100/r.width : (e.clientY-r.top)*100/r.height)
    }
    grip.onkeydown=e=>{
      const change=vertical?{ArrowLeft:-2,ArrowRight:2}:{ArrowUp:-2,ArrowDown:2}
      if (change[e.key]) { e.preventDefault(); resize(percent+change[e.key]) }
    }
    grip.ondblclick=()=>resize(50)
    grid.append(grip)
    return grip
  }
  fit() {
    this.slots.forEach((t,i)=>{
      if (t?.term.element && this.panes[i].body.clientWidth && this.panes[i].body.clientHeight) t.fit.fit()
    })
  }
  highlight() { this.panes.forEach(({pane},i)=>pane.classList.toggle('chosen',i===this.cursor)) }
  paint() {
    this.grid.dataset.mode=this.mode
    this.grips[0].hidden=!['columns','four'].includes(this.mode)
    this.grips[1].hidden=!['rows','four'].includes(this.mode)
    for (const t of this.tabs.values()) {
      if (!this.slots.includes(t) && t.box.parentNode!==this.park) this.park.append(t.box)
    }
    this.panes.forEach(({pane,title,body,empty},i)=>{
      const t=this.slots[i]
      pane.hidden=i>=this.slots.length
      title.hidden=!t || this.mode==='one'
      if (t) {
        title.textContent=t.profile.name+' · '+t.number
        title.title=t.profile.user+'@'+t.profile.host
        if (t.box.parentNode!==body) {
          body.append(t.box)
          if (t.term.element) t.term.open(t.box)
        }
      }
      empty.hidden=!!t
    })
    this.highlight()
    this.fit()
  }
  setMode(mode,active) {
    const count={one:1,columns:2,rows:2,four:4}[mode]
    if (!count) return
    const slots=this.slots.slice(0,count)
    this.cursor=Math.min(this.cursor,count-1)
    if (active && !slots.includes(active)) slots[this.cursor]=active
    const more=[...this.tabs.values()].filter(t=>!slots.includes(t))
    for (let i=0;i<count;i++) if (!slots[i]) slots[i]=more.shift() || null
    this.mode=mode; this.slots=slots
    if (active && slots.includes(active)) this.cursor=slots.indexOf(active)
    this.paint()
  }
  restore(saved,tabs) {
    this.setMode(saved.mode,null)
    this.slots=this.slots.map((_,i)=>tabs[saved.slots[i]] || null)
    this.cursor=Math.min(saved.cursor,this.slots.length-1)
    this.grips.forEach((g,i)=>g.setPercent(saved.ratios[i]))
    this.paint()
  }
  place(t,index) {
    const old=this.slots.indexOf(t)
    if (index===undefined) {
      const vacant=this.slots.indexOf(null)
      index=old>=0 ? old : vacant>=0 ? vacant : this.cursor
    }
    if (index<0 || index>=this.slots.length) index=0
    if (old>=0 && old!==index) this.slots[old]=this.slots[index]
    this.slots[index]=t; this.cursor=index
    this.paint()
  }
  remove(t) {
    const index=this.slots.indexOf(t)
    if (index>=0) this.slots[index]=[...this.tabs.values()].find(other=>!this.slots.includes(other)) || null
    this.paint()
  }
}

function installTerminalClipboard(t,api) {
  let cleanupGesture=()=>{}
  t.box.addEventListener('mousedown',e=>{
    if (e.button!==0) return
    cleanupGesture()
    const view=t.box.ownerDocument.defaultView
    const startX=e.clientX,startY=e.clientY
    let dragged=false
    const move=ev=>{ if (Math.abs(ev.clientX-startX)+Math.abs(ev.clientY-startY)>2) dragged=true }
    const up=ev=>{
      if (ev.button!==0) return
      move(ev); cleanupGesture()
      if (!dragged) return
      const selection=t.term.getSelection()
      if (selection) api.clipboardWrite(selection).catch(err=>t.owner?.notify(err))
    }
    cleanupGesture=()=>{
      view.removeEventListener('mousemove',move,true)
      view.removeEventListener('mouseup',up)
      view.removeEventListener('blur',cleanupGesture)
    }
    view.addEventListener('mousemove',move,true)
    view.addEventListener('mouseup',up)
    view.addEventListener('blur',cleanupGesture)
  },true)
  // Clipboard text is untrusted: a line break runs a command, and an embedded
  // ESC[201~ would end bracketed paste early. Strip controls, ask before line breaks.
  async function pasteText(text) {
    if (!text || t.status!=='ready' || !t.owner) return
    const clean=text.replace(/\r\n?/g,'\n').replace(/[\x00-\x08\x0b-\x1f\x7f-\x9f]/g,'')
    if (!clean) return
    if (clean.includes('\n')) {
      const desk=t.owner
      if (desk.window.document.querySelector('dialog[open]')) return
      const lines=clean.replace(/\n+$/,'').split('\n')
      const first=lines[0].length>80 ? lines[0].slice(0,80)+'…' : lines[0]
      const ok=await desk.confirmAction('여러 줄 붙여넣기',
        '줄바꿈이 포함된 '+lines.length+'줄을 붙여넣습니다. 셸이 각 줄을 바로 실행할 수 있습니다. 첫 줄: '+first,'붙여넣기')
      if (!ok || t.status!=='ready' || !t.owner) { if (t.owner) t.term.focus(); return }
    }
    t.term.focus()
    t.term.paste(clean)
  }
  t.box.addEventListener('contextmenu',async e=>{
    e.preventDefault(); e.stopPropagation()
    if (t.status!=='ready') return
    t.term.focus()
    try { await pasteText(await api.clipboardRead()) }
    catch (err) { t.owner?.notify(err) }
  },true)
  // Keyboard pastes (Ctrl+Shift+V, Shift+Insert) take the same path instead of xterm's own.
  t.box.addEventListener('paste',e=>{
    e.preventDefault(); e.stopPropagation()
    pasteText(e.clipboardData?.getData('text/plain') || '').catch(err=>t.owner?.notify(err))
  },true)
  t.stopClipboard=()=>cleanupGesture()
}
