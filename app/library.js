'use strict'

function setupLibrary({window,key,$,api,el,icon,btn,profileRow,askConnect,address,reload,home,confirmAction,toast,message}) {
  let sessions=[], folders=[], scope='*', editing='', preview=null
  let paths=new Map(), ordered=[], importBusy=false
  const collapsed=new Set()
  const folderForm=$('folderForm').elements
  const root='미분류'
  const profileDrag='application/x-harbor-profile'
  const currentFolder=()=>scope==='*'?'':scope

  function option(select,value,label) {
    const opt=el('option','',label)
    opt.value=value; select.append(opt)
  }
  function chooseFolder(select,selected,exclude='',all=false) {
    select.replaceChildren()
    if (all) option(select,'*','모든 세션')
    option(select,'',all?root:'최상위')
    for (const f of ordered) {
      const path=paths.get(f.id)
      if (!exclude || !path.some(p=>p.id===exclude)) option(select,f.id,path.map(p=>p.name).join(' / '))
    }
    select.value=selected || ''
  }
  function rebuildPaths() {
    paths=new Map()
    const children=new Map()
    for (const f of folders) {
      if (!children.has(f.parentId)) children.set(f.parentId,[])
      children.get(f.parentId).push(f)
    }
    ordered=[]
    function walk(id,path) {
      const items=children.get(id) || []
      items.sort((a,b)=>a.name.localeCompare(b.name,'ko'))
      for (const f of items) {
        const next=path.concat(f)
        ordered.push(f); paths.set(f.id,next); walk(f.id,next)
      }
    }
    walk('',[])
  }
  function dragProfile(node,p) {
    node.draggable=true
    node.ondragstart=e=>{
      e.dataTransfer.effectAllowed='move'
      e.dataTransfer.setData(profileDrag,p.id)
    }
  }
  function acceptDrop(node,folderId) {
    node.ondragover=e=>{
      if (!e.dataTransfer.types.includes(profileDrag)) return
      e.preventDefault(); e.dataTransfer.dropEffect='move'; node.classList.add('folderDrop')
    }
    node.ondragleave=()=>node.classList.remove('folderDrop')
    node.ondrop=async e=>{
      node.classList.remove('folderDrop')
      const id=e.dataTransfer.getData(profileDrag)
      if (!id) return
      e.preventDefault()
      try { await api.moveProfile(id,folderId); await reload() } catch(err) {toast(message(err))}
    }
  }
  function openFolder(id) {scope=id; home(); render()}
  function renderSide() {
    const side=$('sidebarList')
    side.replaceChildren()
    const members=new Map()
    for (const p of sessions) {
      if (!members.has(p.folderId)) members.set(p.folderId,[])
      members.get(p.folderId).push(p)
    }
    function entries(id,container) {
      for (const p of members.get(id) || []) {
        const node=btn(p.name,e=>{if(e.detail===0) askConnect(p)},'sideitem','server',address(p)+' · 두 번 클릭하여 연결')
        node.ondblclick=()=>askConnect(p)
        dragProfile(node,p); container.append(node)
      }
    }
    function branch(id,name,container) {
      const row=el('div','treeRow'+(scope===id?' selected':''))
      const closed=collapsed.has(id)
      const toggle=btn(closed?'▸':'▾',()=>{if (closed) collapsed.delete(id); else collapsed.add(id); renderSide()},'twisty',null,name+(closed?' 펼치기':' 접기'))
      toggle.setAttribute('aria-expanded',String(!closed))
      row.append(toggle,btn(name,()=>openFolder(id),'sideitem','folder'))
      acceptDrop(row,id); container.append(row)
      const content=el('div','treeChildren')
      content.hidden=closed; container.append(content)
      return content
    }
    if (!folders.length) { entries('',side); return }
    const containers=new Map()
    for (const f of ordered) {
      const container=branch(f.id,f.name,containers.get(f.parentId) || side)
      containers.set(f.id,container); entries(f.id,container)
    }
    entries('',branch('',root,side))
  }
  function render() {
    const list=$('profiles')
    list.replaceChildren()
    chooseFolder($('scope'),scope,'',true)
    $('folderEdit').hidden=$('folderDelete').hidden=!currentFolder()
    const q=$('search').value.trim().toLowerCase()
    for (const p of sessions) {
      if (scope!=='*' && scope!==p.folderId) continue
      const path=(paths.get(p.folderId) || []).map(f=>f.name).join(' / ')
      if (q && !(p.name+' '+address(p)+' '+path).toLowerCase().includes(q)) continue
      const row=profileRow(p,scope==='*'?path:'')
      dragProfile(row,p); list.append(row)
    }
    $('profileCount').textContent=list.childElementCount
    if (!list.childElementCount) {
      const empty=el('div','empty')
      empty.append(icon(q?'search':scope==='*'?'terminal':'folder'),
        el('h3','',q?'검색 결과가 없습니다':scope==='*'?'저장된 세션이 없습니다':'이 폴더에 세션이 없습니다'))
      if (q) empty.append(btn('검색 지우기',()=>{$('search').value='';render()}))
      else empty.append(el('p','',scope==='*'?'새 세션을 만들거나 다른 SSH 도구의 세션을 가져오세요.':'새 세션을 만들거나 저장한 세션을 이 폴더로 끌어오세요.'))
      list.append(empty)
    }
    renderSide()
  }
  $('search').oninput=render
  $('scope').onchange=e=>openFolder(e.target.value)
  function folderEditor(id) {
    editing=id
    const f=folders.find(x=>x.id===id)
    $('folderTitle').textContent=f?'폴더 편집':'새 폴더'
    folderForm.folderName.value=f?.name || ''
    chooseFolder(folderForm.parentId,f?.parentId ?? currentFolder(),id)
    $('folderError').textContent=''
    $('folderDialog').showModal(); folderForm.folderName.focus()
  }
  $('folderEdit').onclick=()=>folderEditor(currentFolder())
  $('folderNew').onclick=()=>folderEditor('')
  $('folderForm').onsubmit=async e=>{
    e.preventDefault()
    const button=e.submitter
    if (button) button.disabled=true
    try {
      scope=await api.folderSave({id:editing,name:folderForm.folderName.value,parentId:folderForm.parentId.value})
      await reload(); $('folderDialog').close()
    } catch(err){$('folderError').textContent=message(err)}
    finally{if (button) button.disabled=false}
  }
  $('folderDelete').onclick=async ()=>{
    const f=folders.find(x=>x.id===scope)
    if (!f || !await confirmAction('폴더 삭제','‘'+f.name+'’ 폴더를 삭제하고 안의 세션과 하위 폴더를 한 단계 위로 옮길까요?','폴더 삭제')) return
    try {await api.folderRemove(f.id); scope=f.parentId || '*'; await reload()} catch(err){toast(message(err))}
  }

  const selected=new Set()
  function importCount() {
    $('importApply').disabled=importBusy || !selected.size
    $('importApply').textContent=selected.size?selected.size+'개 가져오기':'가져오기'
    $('importAll').checked=!!preview?.rows.length && selected.size===preview.rows.length
    $('importAll').indeterminate=selected.size>0 && ! $('importAll').checked
  }
  function showPreview(data) {
    preview=data; selected.clear()
    const rows=$('importRows')
    rows.replaceChildren(); $('importPreview').hidden=!data
    $('importInfo').textContent=data?data.source+' · '+data.filename+' · SSH '+data.rows.length+'개 · 제외 '+data.skipped+'개':''
    data?.rows.forEach((p,i)=>{
      selected.add(i)
      const row=el('label','importRow'), check=el('input'), info=el('span')
      check.type='checkbox'; check.checked=true
      check.onchange=()=>{if(check.checked) selected.add(i); else selected.delete(i); importCount()}
      const host=p.host.includes(':')?'['+p.host+']':p.host
      info.append(el('strong','',p.name),el('small','', (p.user?p.user+'@':'')+host+':'+p.port+(p.user?'':' · 사용자 입력 필요')))
      if (p.keyFile) info.append(el('small','','개인 키 · '+p.keyFile))
      else if (p.needsKey) info.append(el('small','','가져온 뒤 개인 키 파일을 선택하세요'))
      row.append(check,info,el('small','',p.group.join(' / ') || '최상위')); rows.append(row)
    })
    importCount()
  }
  $('importAll').onchange=e=>{
    const on=e.target.checked
    selected.clear()
    $('importRows').querySelectorAll('input').forEach((cb,i)=>{cb.checked=on;if(on)selected.add(i)})
    importCount()
  }
  let generation=0
  function busy(on) {
    importBusy=on; $('browseImport').disabled=on; $('importSource').disabled=on; importCount()
  }
  async function loadImport(file) {
    const request=++generation
    busy(true)
    try {
      const result=await api.previewImport(key,file)
      if (request===generation && result) showPreview(result)
    } catch(err){if(request===generation){showPreview(null);$('importInfo').textContent=message(err)}}
    finally {if(request===generation) busy(false)}
  }
  $('importOpen').onclick=async ()=>{
    const request=++generation
    const src=$('importSource')
    src.hidden=true; src.replaceChildren(); showPreview(null); busy(false)
    chooseFolder($('importFolder'),currentFolder())
    $('importDialog').showModal()
    const files=await api.detectImports()
    if (request!==generation || !files.length) return
    option(src,'','이 PC에서 찾은 설정 파일…')
    for (const file of files) option(src,file,file)
    src.hidden=false
  }
  $('browseImport').onclick=()=>loadImport('')
  $('importSource').onchange=e=>{if(e.target.value) loadImport(e.target.value)}
  $('importDialog').onclose=()=>{generation++; showPreview(null); api.cancelImport(key).catch(()=>{})}
  $('importApply').onclick=async ()=>{
    if (!preview || !selected.size || importBusy) return
    busy(true)
    try {
      const dest=$('importFolder').value
      const result=await api.applyImport(key,preview.token,[...selected],dest)
      scope='*'; $('search').value=''; await reload(); $('importDialog').close()
      toast(result.added+'개 가져옴 · 기존 또는 중복 세션 '+result.duplicates+'개 건너뜀')
    } catch(err){$('importInfo').textContent=message(err)}
    finally{busy(false)}
  }
  return {chooseFolder,currentFolder,update(data){
    sessions=data.sessions; folders=data.folders; rebuildPaths()
    if (scope!=='*' && scope && !paths.has(scope)) scope='*'
    render()
  }}
}
