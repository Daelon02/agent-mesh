// One ordered queue per chat. A WS echo cannot overtake its HTTP acknowledgement.
function setupDrafts() {
  const states = new Map();
  const active = () => states.get(current);
  const locked = () => !active()?.ready || active().sending;
  const endpoint = s => path(s.id) + '/draft';
  const valid = s => states.get(s.id) === s;
  function paint() {
    const s = active();
    $('prompt').disabled = $('attach').disabled = locked();
    $('send').disabled = locked() || !!s?.conflict;
    $('conflict').hidden = !s?.conflict;
    $('sync').classList.toggle('warn',!!s?.error);
    $('sync').textContent = !s ? '' : s.error ? t('unsaved') : !s.ready ? t('loadingDraft') :
      s.conflict ? '' : s.dirty ? t('savingDraft') : s.text || attachments.count() ? t('savedDraft') : '';
    $('sync').disabled = !s?.error;
  }
  function queue(s, job) {
    const task = s.tail.then(async () => {
      if (!valid(s)) return;
      try { await job(); s.error = false; }
      catch (err) {
        if (err.message === '412') {
          if (s.dirty) s.conflict = true;
          else if (valid(s)) setTimeout(() => pull(s), 150);
        } else {
          s.error = true;
          if (s === active() && ['413','422'].includes(err.message)) problem(t(err.message === '413' ? 'limits' : 'unreadable'));
        }
        throw err;
      } finally { if (s === active()) paint(); }
    });
    s.tail = task.catch(() => {});
    return task;
  }
  async function refresh(s,force = false) {
    const snapshot = await api(endpoint(s));
    if (!valid(s) || (s.ready && !force && s.instance === snapshot.instance && s.rev === snapshot.revision)) return;
    if (s.dirty && !force) { s.conflict = true; return; }
    const incoming = force || s.instance !== snapshot.instance || s.files !== snapshot.files_version ? await attachments.restore(s.id,snapshot) : null;
    if (!valid(s)) return;
    if (s.dirty && !force) { s.conflict = true; return; }
    s.text = snapshot.text;
    s.instance = snapshot.instance;
    s.rev = snapshot.revision;
    s.files = snapshot.files_version;
    s.ready = true; s.conflict = false; s.dirty = false; s.changedFiles = false;
    if (incoming) attachments.replace(s.id,incoming);
    if (s === active()) $('prompt').value = s.text;
  }
  function pull(s, rev) {
    if (!s || !valid(s)) return;
    queue(s, async () => {
      if (rev === undefined || s.rev < rev) await refresh(s);
    }).catch(() => {});
  }
  function open(id) {
    if (id && !states.has(id)) {
      states.set(id,{id,text:'',rev:-1,files:-1,edit:0,fileEdit:0,tail:Promise.resolve()});
    }
    const s = active();
    $('prompt').value = s?.text || '';
    attachments.stage(); paint(); pull(s);
  }
  async function save(s) {
    if (!s.dirty || s.conflict) return;
    const edit = s.edit, fileEdit = s.fileEdit, changed = s.changedFiles;
    const route = endpoint(s) + '/' + s.rev;
    const result = changed ? await api(route,attachments.form(s.id,s.text),'PUT',s.instance) :
      await api(route,{text:s.text},'PATCH',s.instance);
    s.rev = result.revision;
    s.files = result.files_version;
    if (changed && fileEdit === s.fileEdit) {
      attachments.saved(s.id,s.files);
      s.changedFiles = false;
    }
    if (edit === s.edit) s.dirty = false;
  }
  function flush(s = active()) {
    if (!s?.dirty || s.conflict || s.sending) return;
    clearTimeout(s.timer);
    queue(s, () => save(s)).catch(() => {});
  }
  function edit(files) {
    const s = active();
    if (!s || locked()) return;
    s.text = $('prompt').value; s.dirty = true; s.error = false;
    s.edit++;
    if (files) { s.fileEdit++; s.changedFiles = true; }
    clearTimeout(s.timer);
    s.timer = setTimeout(() => flush(s),files ? 60 : 350);
    paint();
  }
  async function send(id,prompt) {
    const s = states.get(id);
    if (!s || locked() || s.conflict) return;
    if (s.text !== prompt) edit(false);
    clearTimeout(s.timer);
    s.sending = true; paint();
    try {
      await queue(s,async () => {
        await save(s);
        if (s.conflict || !valid(s)) return;
        const result = await api(endpoint(s) + '/' + s.rev + '/send',{},'POST',s.instance);
        if (!valid(s)) return;
        s.rev = result.revision; s.files = result.files_version; s.text = '';
        attachments.replace(id,[]);
        if (id === current) $('prompt').value = '';
      });
    } finally {
      s.sending = false;
      if (id === current) { attachments.stage(); paint(); }
    }
  }
  function changed(id,rev) {
    const s=states.get(id);
    if (!s || rev <= s.rev) return;
    if (s === active() || s.dirty || s.sending) pull(s,rev);
  }
  function reconnect() {
    for (const s of states.values()) {
      if (s.dirty && !s.conflict) flush(s);
      if (s === active()) pull(s);
    }
  }
  function clear() {
    states.forEach(s => clearTimeout(s.timer));
    states.clear(); paint();
  }
  $('prompt').oninput = () => edit(false);
  $('sync').onclick = reconnect;
  $('mine').onclick = () => {
    const s = active();
    queue(s,async () => {
      const latest = await api(endpoint(s));
      s.instance = latest.instance; s.rev = latest.revision; s.changedFiles = true; s.conflict = false;
      await save(s);
    }).catch(() => {});
  };
  $('shared').onclick = () => {
    const s = active();
    s.sending = true; paint();
    queue(s,() => refresh(s,true)).finally(() => {
      s.sending = false;
      if (s === active()) {attachments.stage();paint();}
    }).catch(() => {});
  };
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) states.forEach(s => flush(s));
    else reconnect();
  });
  window.addEventListener('pagehide',() => states.forEach(s => flush(s)));
  window.addEventListener('beforeunload',e => {
    if ([...states.values()].some(s => s.dirty || s.sending)) {e.preventDefault();e.returnValue='';}
  });
  return {paint,locked,open,edit,flush,send,changed,reconnect,clear};
}
