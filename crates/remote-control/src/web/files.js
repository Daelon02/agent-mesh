// Each composer owns its own selection. Only changed file sets need a multipart save.
function setupAttachments() {
  const pending = new Map();
  const viewer = $('viewer'), stageBox = $('stage'), picker = $('picker');
  const files = () => pending.get(current) || [];
  const busy = () => sharedDrafts.locked();
  let target, viewing, zoom = 1;
  const sizes = n => n < 1024 ? n + ' B' : n < 1048576 ? Math.ceil(n / 1024) + ' KiB' : (n / 1048576).toFixed(1) + ' MiB';
  const imageType = file => /^image\/(png|jpeg|gif|webp|bmp)$/i.test(file.type);

  function add(list, id) {
    if (!id || id !== current || busy() || !list.length) return;
    const selected = files();
    if (selected.length + list.length > 6 ||
        [...selected, ...list].reduce((sum, item) => sum + item.size, 0) > 12 * 1024 * 1024) {
      problem(t('limits')); return;
    }
    if ([...list].some(file => !file.size)) {problem(t('unreadable')); return;}
    for (const file of list) {
      const image = imageType(file);
      selected.push({name:file.name,size:file.size,image,file,thumb:image ? URL.createObjectURL(file) : null});
    }
    pending.set(id,selected);
    problem(''); stage(); sharedDrafts.edit(true);
  }
  function release(item) {
    if (viewing === item) viewer.close();
    if (item.thumb) URL.revokeObjectURL(item.thumb);
  }
  function clear() {
    viewer.close(); picker.close();
    for (const items of pending.values()) items.forEach(release);
    pending.clear(); stage();
  }
  $('attach').onclick = () => { target = current; picker.showModal(); };
  $('closePicker').onclick = () => picker.close();
  picker.onclick = e => { if (e.target === picker) picker.close(); };
  for (const key of ['photos','documents']) {
    $(key).onchange = e => {
      add(e.target.files,target);
      e.target.value = ''; picker.close();
    };
  }
  $('prompt').onpaste = e => {
    if (e.clipboardData?.files.length) {
      e.preventDefault(); add(e.clipboardData.files,current);
    }
  };
  for (const event of ['dragover','drop']) {
    document.addEventListener(event, e => {
      if (!e.dataTransfer?.types.includes('Files')) return;
      e.preventDefault();
      if (event === 'drop' && !document.querySelector('dialog[open]')) add(e.dataTransfer.files,current);
    });
  }
  function card(item, index) {
    const wrapper = make('div',null,'file');
    const open = button('', () => preview(item),'fileOpen');
    open.title = item.name;
    if (item.thumb) {
      const img = make('img');
      img.loading = 'lazy'; img.alt = '';
      if(item.file) img.src=item.thumb;
      else signedImage(img,item,'thumbnail').catch(()=>img.remove());
      open.append(img);
    } else {
      const ext = item.name.includes('.') ? item.name.split('.').pop().toUpperCase().slice(0,5) : 'FILE';
      open.append(make('span',ext,'ext'));
    }
    const label = make('span');
    label.append(make('strong',item.name),make('small',sizes(item.size)));
    open.append(label); wrapper.append(open);
    if (item.file) {
      const remove = button('×', () => {
        if (busy()) return;
        files().splice(index,1); release(item); stage(); sharedDrafts.edit(true);
      },'remove');
      remove.disabled = busy();
      remove.ariaLabel = t('remove') + ' ' + item.name;
      wrapper.append(remove);
    }
    return wrapper;
  }
  function stage() {
    $('staged').hidden = !files().length;
    $('staged').replaceChildren(...files().map(card));
    $('send').disabled = $('attach').disabled = busy();
    if (data) live();
  }
  function history(m) {
    const row = make('div',null,'files');
    for (const file of m.attachments) {
      const url = '/api/v1/messages/' + encodeURIComponent(m.id) + '/attachments/' + file.ordinal;
      row.append(card({...file,url,thumb:file.image ? url + '/thumbnail' : null}));
    }
    return row;
  }
  function replace(id,items) {
    (pending.get(id) || []).forEach(release);
    pending.set(id, items.map(item => ({...item,thumb:item.image ? URL.createObjectURL(item.file) : null})));
    if (id === current) stage();
  }
  function address(id,version,index) {
    return '/api/v1' + path(id) + '/draft/' + version + '/files/' + index;
  }
  async function restore(id,snapshot) {
    const items = [];
    for (const info of snapshot.attachments) {
      const url = address(id,snapshot.files_version,info.ordinal);
      const response = await get({url},'original');
      const file = new File([await response.blob()],info.name);
      items.push({...info,url,file});
    }
    return items;
  }
  function form(id,text) {
    const body = new FormData();
    body.append('prompt',text);
    for (const item of pending.get(id) || []) body.append('file',item.file);
    return body;
  }
  function saved(id,version) {
    (pending.get(id) || []).forEach((item,i) => {item.url=address(id,version,i);});
  }

  async function get(item,kind) {
    const res = await protectedFetch(item.url + '/' + kind, {cache:'no-store',redirect:'error'});
    if (res.status === 401) logout();
    if (!res.ok) throw new Error(String(res.status));
    return res;
  }
  viewer.onclose = () => {
    viewing = null;
    stageBox.replaceChildren();
    $('filename').textContent = '';
  };
  $('closeFile').onclick = () => viewer.close();
  $('download').onclick = async () => {
    const item = viewing;
    try {
      const blob = await (await get(item,'download')).blob();
      if (viewing !== item) return;
      const url = URL.createObjectURL(blob);
      const link = make('a');
      link.download = item.name; link.href = url;
      link.click(); setTimeout(() => URL.revokeObjectURL(url),60000);
    } catch { if (viewing === item) $('download').textContent = t('unavailable'); }
  };
  $('copyText').onclick = async () => {
    const content = stageBox.querySelector('pre');
    if (!content) return;
    try { await navigator.clipboard.writeText(content.textContent); }
    catch {
      // Clipboard API is restricted on plain HTTP. Leave a selection for manual copying.
      const selection = getSelection();
      selection.selectAllChildren(content);
      if (!document.execCommand('copy')) return;
      selection.removeAllRanges();
    }
    $('copyText').textContent = t('copied');
  };
  async function preview(item) {
    viewing = item;
    $('filename').textContent = item.name;
    $('download').hidden = !!item.file;
    $('download').textContent = t('download');
    $('copyText').hidden = $('zoom').hidden = true;
    $('copyText').textContent = t('copy');
    stageBox.textContent = '…';
    viewer.showModal();
    try {
      if (item.image) {
        const img = make('img');
        img.alt = item.name;
        img.onload = () => {
          if (item !== viewing) return;
          $('zoom').hidden = false;
          scale(1);
        };
        img.onerror = () => { if (item === viewing) stageBox.textContent = t('unavailable'); };
        stageBox.replaceChildren(img);
        if(item.file) img.src=item.thumb;
        else await signedImage(img,item,'preview');
        return;
      }
      if (item.file && !item.url && /\.(pdf|docx)$/i.test(item.name)) {
        stageBox.textContent = t('afterSend'); return;
      }
      if (item.file && !item.url && item.size > 256 * 1024) throw new Error();
      const text = item.file && !item.url ? await item.file.text() : await (await get(item,'preview')).text();
      if (item !== viewing) return;
      if (text.includes('\0')) throw new Error();
      stageBox.replaceChildren(make('pre',text));
      stageBox.scrollTop = 0;
      $('copyText').hidden = false;
    } catch { if (item === viewing) stageBox.textContent = t('unavailable'); }
  }
  function scale(factor) {
    const img = stageBox.querySelector('img');
    if (!img?.naturalWidth) return;
    const w = stageBox.clientWidth, h = stageBox.clientHeight;
    const x = (stageBox.scrollLeft + w/2) / stageBox.scrollWidth;
    const y = (stageBox.scrollTop + h/2) / stageBox.scrollHeight;
    zoom = Math.max(0.5,Math.min(8,factor));
    const fit = Math.min(w / img.naturalWidth, h / img.naturalHeight);
    img.style.width = Math.round(img.naturalWidth * fit * zoom) + 'px';
    img.style.height = Math.round(img.naturalHeight * fit * zoom) + 'px';
    stageBox.scrollLeft = x * stageBox.scrollWidth - w/2;
    stageBox.scrollTop = y * stageBox.scrollHeight - h/2;
    $('fit').textContent = Math.round(zoom * 100) + '%';
  }
  $('fit').onclick = () => scale(1);
  $('larger').onclick = () => scale(zoom * 1.25);
  $('smaller').onclick = () => scale(zoom / 1.25);
  stageBox.ondblclick = () => scale(zoom === 1 ? 2 : 1);
  stageBox.addEventListener('wheel', e => {
    if (!viewing?.image) return;
    e.preventDefault(); scale(zoom * (e.deltaY < 0 ? 1.15 : 1/1.15));
  },{passive:false});
  let initial;
  const distance = ([a,b]) => Math.hypot(a.clientX-b.clientX,a.clientY-b.clientY);
  stageBox.addEventListener('touchstart', e => {
    if (e.touches.length === 2) initial = distance(e.touches) / zoom;
  });
  stageBox.addEventListener('touchmove', e => {
    if (!viewing?.image || e.touches.length !== 2 || !initial) return;
    e.preventDefault(); scale(distance(e.touches) / initial);
  },{passive:false});
  window.addEventListener('resize', () => scale(zoom));
  return {stage,clear,history,replace,restore,form,saved,busy,count:() => files().length};
}
