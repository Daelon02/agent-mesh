'use strict';
const $ = id => document.getElementById(id);
const fragment = new URLSearchParams(location.hash.slice(1));
let signer, pairing = fragment.get('ticket');
history.replaceState(null, '', '/');
fragment.delete('ticket');

let uk = navigator.language.startsWith('uk');
const words = {
  compare:['Match these digits in Settings → Remote Control → Trusted devices on your computer, then press Trust.','Звірте код на комп’ютері в Налаштуваннях → Віддалене керування → Довірені пристрої та натисніть «Довіряти».'],
  denied:['Request declined or expired. Scan the QR code again.','Запит відхилено або час вичерпано. Відскануйте QR-код ще раз.'],
  savingDraft:['Saving draft…','Збереження…'],savedDraft:['Draft synced','Синхронізовано'],unsaved:['Not synced · Retry','Не збережено · Повторити'],
  conflictDraft:['Draft changed on another device.','Чернетку змінено на іншому пристрої.'],mine:['Keep mine','Залишити мою'],shared:['Use shared','Взяти спільну'],
  loadingDraft:['Loading draft…','Завантаження…'],
  attach:['Attach files','Додати вкладення'], photos:['Photos or camera','Фото або камера'], browse:['Browse files','Вибрати файли'],
  limits:['Up to 6 files · 12 MiB total · 256 KiB extracted text','До 6 файлів · разом 12 МіБ · 256 КіБ витягнутого тексту'],
  unreadable:['Cannot read this file. Use JPEG, PNG, GIF, WebP, BMP, a text PDF, DOCX or UTF-8.','Не вдалося прочитати файл. Виберіть JPEG, PNG, GIF, WebP, BMP, текстовий PDF, DOCX або UTF-8.'],
  unavailable:['Preview unavailable','Перегляд недоступний'], download:['Download','Завантажити'], copy:['Copy','Копіювати'],
  copied:['Copied','Скопійовано'], remove:['Remove','Прибрати'], close:['Close','Закрити'], uploading:['Uploading…','Завантаження…'],
  conflict:['Check that the chat is idle and the selected model accepts these files.','Перевірте, чи чат вільний і чи модель підтримує ці вкладення.'],
  zoomIn:['Zoom in','Збільшити'], zoomOut:['Zoom out','Зменшити'], reset:['Fit to screen','Вмістити на екран'],
  afterSend:['Preview available once the draft is saved.','Перегляд буде доступний після збереження чернетки.'],
  intro:['Paste the one-time pairing link from Remote Control on your desktop.','Вставте одноразове посилання із розділу «Віддалене керування» на комп’ютері.'],
  keys:['Device key unavailable. Use HTTPS and allow browser storage, then scan a new QR.','Ключ недоступний. Відкрийте HTTPS, дозвольте зберігання даних і відскануйте новий QR-код.'],
  token:['One-time pairing link','Одноразове посилання'], connect:['Connect','Підключити'], new:['+ New chat','+ Новий чат'],
  inbox:['Inbox','Вхідні'], stop:['Stop','Зупинити'], agent:['Agent','Агент'], name:['Chat title','Назва чату'],
  cancel:['Cancel','Скасувати'], create:['Create','Створити'], open:['Open chat','Відкрити чат'],
  approve:['Approve','Погодити'], reject:['Reject','Відхилити'], forward:['Forward','Передати'],
  message:['Write a message…','Напишіть повідомлення…'], send:['Send','Надіслати'], model:['Model','Модель'],
  online:['Connected','Підключено'], offline:['Reconnecting…','Повторне підключення…'],
  active:['Running','Виконується'], empty:['No active runs or approvals','Немає активних запусків чи погоджень'],
  problem:['Could not complete the request. Try again.','Не вдалося виконати запит. Спробуйте ще раз.'],
  invalid:['Pairing failed. Scan a new QR.','Не вдалося підключитися. Відскануйте новий QR-код.'],
  slow:['Too many attempts. Wait one minute.','Забагато спроб. Зачекайте хвилину.'],
  default:['Default model','Типова модель'], noChat:['Select a chat or start a new one','Виберіть чат або створіть новий'],
  preparing:['Preparing','Підготовка'],connecting:['Connecting','Підключення'],checking_account:['Checking account','Перевірка акаунту'],
  opening_session:['Opening session','Відкриття сесії'], waiting:['Waiting','Очікування'],queued:['Queued','У черзі'],
  thinking:['Thinking','Обробка'],searching:['Searching','Пошук'],compacting:['Compacting','Стиснення контексту'],
  writing:['Writing','Формування відповіді'],saving:['Saving','Збереження'], failed:['Generation failed','Помилка генерації']
};
const t = key => words[key]?.[uk ? 1 : 0] || key;
function translate(){
  document.documentElement.lang = uk ? 'uk' : 'en';
  document.querySelectorAll('[data-t]').forEach(n => n.textContent = t(n.dataset.t));
  $('language').textContent = uk ? 'EN' : 'УКР';
  $('prompt').placeholder = t('message');
  $('send').ariaLabel = t('send');
  $('model').ariaLabel = t('model');
  for (const [id,key] of Object.entries({attach:'attach',closePicker:'close',closeFile:'close',larger:'zoomIn',smaller:'zoomOut',fit:'reset'})){
    $(id).ariaLabel = $(id).title = t(key);
  }
}
translate();
let data, current, inbox = false, socket, refreshTimer, retry, version = 0, page = 0;
const drafts = new Map(), progress = new Map(), collapsed = new Set();
const attachments = setupAttachments();
const sharedDrafts = setupDrafts();
const agent = id => data.agents.find(a => a.id === id);
const chat = id => data.chats.find(c => c.id === id);
const nameOf = id => agent(id)?.name || '…';
const path = id => '/chats/' + encodeURIComponent(id);
function make(tag, text, cls) {
  const n = document.createElement(tag);
  if (text != null) n.textContent = text;
  if (cls) n.className = cls;
  return n;
}
function button(text, action, cls) {
  const n = make('button', text, cls);
  n.type = 'button';
  n.onclick = async () => {
    n.disabled = true;
    try { await action(); } catch { problem(); } finally { n.disabled = false; }
  };
  return n;
}
function problem(message = t('problem')) {
  $('error').textContent = message;
  $('error').hidden = !message;
}
function logout() {
  signer = null;
  clearTimeout(retry); clearTimeout(refreshTimer); refreshTimer = null;
  if (socket) { socket.onclose = null; socket.close(); socket = null; }
  version++; page++; data = null; current = null;
  drafts.clear(); progress.clear(); sharedDrafts.clear();
  attachments.clear();
  $('app').hidden = true; $('login').hidden = false;
  $('create').close();
  $('prompt').value = '';
  for (const key of ['feed','pending','live','tree','agent','title','subtitle','model']) $(key).replaceChildren();
}
async function api(route, body, method, instance) {
  const multipart = body instanceof FormData;
  const headers = body && !multipart ? {'Content-Type':'application/json'} : {};
  if (instance) headers['X-Mesh-Instance'] = instance;
  const request = ['/auth/pair','/auth/status'].includes(route) ? fetch : protectedFetch;
  const response = await request('/api/v1' + route, {
    method: method || (body ? 'POST' : 'GET'),
    headers,
    body: multipart ? body : body ? JSON.stringify(body) : undefined, cache:'no-store', redirect:'error'
  });
  if (response.status === 401) logout();
  if (!response.ok) throw new Error(String(response.status));
  return response.status === 204 ? null : response.json();
}
async function pair(token) {
  $('pairError').textContent = '';
  $('token').value = '';
  const submit = $('pair').querySelector('button');
  submit.disabled = true;
  try {
    if (token.includes('#')) token = new URLSearchParams(token.split('#')[1]).get('ticket');
    if (!/^[\w-]{43}$/.test(token || '')) throw new Error('invalid');
    await checkTrust(await enroll(token));
  } catch(e) {
    logout();
    $('pairError').textContent = t(e.message === '429' ? 'slow' : e.message==='keys'?'keys':'invalid');
  } finally {
    submit.disabled = false;
  }
}
async function checkTrust(result) {
  if (result.bound) {
    const saved=await deviceKey();
    if (!saved?.key || (result.code && saved.code!==result.code)) throw new Error('keys');
    signer=saved.key;
  } else if (location.protocol==='https:') throw new Error('keys');
  if (result.status === 'trusted') {
    $('verify').hidden = true;
    $('digits').textContent = '';
    $('pair').classList.remove('waiting');
    return start();
  }
  $('login').hidden = false;
  $('pair').classList.add('waiting');
  $('verify').hidden = false;
  $('digits').textContent = result.code;
  setTimeout(async () => {
    try { await checkTrust(await api('/auth/status')); }
    catch {
      logout(); $('verify').hidden = true; $('digits').textContent = '';
      $('pair').classList.remove('waiting');
      $('pairError').textContent=t('denied');
    }
  },1800);
}
$('pair').onsubmit = e => { e.preventDefault(); pair($('token').value.trim()); };
$('menu').onclick = () => $('app').classList.toggle('open');
$('shade').onclick = () => $('app').classList.remove('open');
$('language').onclick = () => { uk = !uk; translate(); render(); sharedDrafts.paint(); };
$('inbox').onclick = () => select(null, true);
$('new').onclick = () => create(chat(current)?.agent_id);
$('cancel').onclick = () => $('create').close();
function create(id) {
  $('agent').replaceChildren(...data.agents.map(a => new Option(a.name, a.id)));
  if (id) $('agent').value = id;
  $('name').value = '';
  $('create').showModal();
  $('name').focus();
}
$('chatForm').onsubmit = async e => {
  e.preventDefault();
  try {
    const c = await api('/chats', {agent_id:$('agent').value,title:$('name').value.trim()});
    $('create').close();
    data.chats.unshift(c); select(c.id); schedule();
  } catch { $('create').close(); problem(); }
};
function select(id, showInbox = false) {
  sharedDrafts.flush();
  current = id; inbox = showInbox;
  sharedDrafts.open(id);
  $('app').classList.remove('open');
  problem(''); render(true);
}
function tree() {
  const nav = $('tree');
  const old = nav.scrollTop;
  nav.replaceChildren();
  $('inbox').classList.toggle('active', inbox);
  $('count').textContent = data.pending_approvals.length + data.runs.length;
  $('new').hidden=!!data.approvals_only;
  $('new').disabled = !data.agents.length;
  const byAgent = new Map(), running = new Set(data.runs.map(r => r.chat_id));
  for (const c of data.chats) {
    if (!byAgent.has(c.agent_id)) byAgent.set(c.agent_id, []);
    byAgent.get(c.agent_id).push(c);
  }
  for (const project of data.workspaces) {
    const folder = make('details');
    folder.open = !collapsed.has(project.id);
    folder.ontoggle = () => folder.open ? collapsed.delete(project.id) : collapsed.add(project.id);
    folder.append(make('summary', project.name));
    for (const a of data.agents.filter(a => a.workspace_id === project.id)) {
      folder.append(button('+  ' + a.name, () => create(a.id), 'group'));
      for (const c of byAgent.get(a.id) || []) {
        folder.append(button((running.has(c.id) ? '●  ' : '') + c.title, () => select(c.id), c.id === current ? 'active' : ''));
      }
    }
    nav.append(folder);
  }
  nav.scrollTop = old;
}
async function deliver(route, source_message_id, edge_id) {
  await api(route, {source_message_id, edge_id});
  schedule();
}
function approval(a) {
  const card = make('div', null, 'ticket');
  const preview = (a.preview || '').replace(/^#+\s*/gm,'').replace(/\*\*|\x60/g,'').replace(/\s+/g,' ');
  card.append(make('strong', nameOf(a.source_agent_id) + ' → ' + nameOf(a.target_agent_id)), make('p',preview));
  const row = make('div', null, 'actions');
  for (const act of ['approve','reject']) {
    row.append(button(t(act), () => deliver('/approvals/' + act, a.source_message_id, a.edge_id), act === 'approve' ? 'primary' : ''));
  }
  if (!data.approvals_only && a.source_chat_id !== current) row.append(button(t('open'), () => select(a.source_chat_id)));
  card.append(row);
  return card;
}
function renderInbox() {
  $('feed').replaceChildren(...data.pending_approvals.map(approval));
  for (const r of data.runs) {
    const c = chat(r.chat_id);
    const card = make('div', null, 'ticket running');
    card.append(make('strong', c?.title), make('p', nameOf(c?.agent_id) + ' · ' + t(progress.get(r.run_id) || 'active')),
      button(t('open'), () => select(r.chat_id)), button(t('stop'), () => api(path(r.chat_id) + '/cancel', {})));
    $('feed').append(card);
  }
  if (!$('feed').childElementCount) $('feed').append(make('p', t('empty')));
}

// Build a small Markdown subset using text nodes only, including for untrusted code.
function markdown(article, source) {
  let code = null, list = null;
  for (const line of source.split(/\r?\n/)) {
    if (/^\x60{3}/.test(line)) {
      list = null;
      if (code) { code = null; continue; }
      const pre = make('pre');
      code = make('code');
      if (line.length > 3) pre.append(make('small', line.slice(3).trim() + '\n'));
      pre.append(code); article.append(pre);
      continue;
    }
    if (code) { code.append(line + '\n'); continue; }
    const [, marker = '', value] = /^(?:(#{1,3}|[-*]|\d+\.)\s+)?([\s\S]*)$/.exec(line);
    const group = marker.startsWith('#') || !marker ? null : /\d/.test(marker) ? 'ol' : 'ul';
    if (!group) list = null;
    else if (list?.localName !== group) { list = make(group); article.append(list); }
    if (!value) continue;
    const block = make(group ? 'li' : marker ? 'h' + marker.length : 'p');
    for (const chunk of value.split(/(\x60[^\x60]+\x60|\*\*[^*]+\*\*|\*[^*]+\*)/)) {
      if (/^\x60.+\x60$/.test(chunk)) block.append(make('code', chunk.slice(1,-1)));
      else if (/^\*\*.+\*\*$/.test(chunk)) block.append(make('strong', chunk.slice(2,-2)));
      else if (/^\*[^*]+\*$/.test(chunk)) block.append(make('em', chunk.slice(1,-1)));
      else block.append(chunk);
    }
    (list || article).append(block);
  }
}
function article(m, a) {
  const n = make('article');
  if (m.attachments?.length) n.append(attachments.history(m));
  if (m.role === 'User') {
    n.className = 'user';
    if (m.content) n.append(make('div',m.content));
    return n;
  }
  markdown(n, m.content);
  const actions = make('div', null, 'actions');
  for (const edge of data.edges) {
    if (m.role === 'Assistant' && edge.source_agent_id === a.id && edge.mode === 'Manual') {
      actions.append(button(t('forward') + ' → ' + nameOf(edge.target_agent_id),
        () => deliver('/forward', m.id, edge.id)));
    }
  }
  if (actions.childElementCount) n.append(actions);
  return n;
}
const scroller = $('scroll');
const nearEnd = () => scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 90;
function live() {
  const run = data.runs.find(r => r.chat_id === current);
  $('stop').hidden = !run;
  $('model').disabled = !!run;
  $('send').hidden = !!run;
  $('hint').textContent = run ? t(progress.get(run.run_id) || 'active') : attachments.busy() ? t('uploading') : '';
  $('live').dataset.run = run?.run_id || '';
  $('live').textContent = run ? drafts.get(run.run_id) || '' : '';
}
let historyId;
async function render(jump = false, reload = true) {
  if (!data) return;
  tree();
  $('status').textContent = t(socket?.readyState === WebSocket.OPEN ? 'online' : 'offline');
  const c = chat(current), a = agent(c?.agent_id);
  $('composer').hidden = $('model').hidden = !a;
  $('title').textContent = inbox ? t('inbox') : c?.title || 'Agent Mesh';
  const provider = {ChatGpt:'ChatGPT', ClaudeDesktop:'Claude'}[a?.provider_kind] || a?.provider_kind;
  $('subtitle').textContent = a ? [...new Set([a.name, provider])].join(' · ') : '';
  $('pending').replaceChildren();
  live();
  if (!a) {
    historyId = null; page++;
    if (inbox) renderInbox();
    else $('feed').replaceChildren(make('p', t('noChat')));
    return;
  }
  const options = [new Option(a.selected_model || t('default'), '')];
  for (const m of a.models) options.push(new Option(m.display_name || m.model_id, m.model_id));
  if (c.model && !options.some(o => o.value === c.model)) options.push(new Option(c.model,c.model));
  $('model').replaceChildren(...options);
  $('model').value = c.model || '';
  $('pending').append(...data.pending_approvals.filter(p => p.source_chat_id === c.id || p.target_agent_id === a.id).map(approval));
  if (historyId !== c.id) { $('feed').replaceChildren(); historyId = null; }
  if (!reload && historyId) return;
  const seq = ++page;
  try {
    const history = await api(path(c.id) + '/messages');
    if (seq !== page) return;
    const follow = jump || !historyId || nearEnd();
    $('feed').replaceChildren(...history.map(m => article(m, a)));
    historyId = c.id;
    if (follow) scroller.scrollTop = scroller.scrollHeight;
  } catch { if (seq === page) problem(); }
}
$('model').onchange = async () => {
  try { await api(path(current) + '/model', {model:$('model').value || null}, 'PATCH'); }
  catch { problem(); }
  schedule();
};
$('stop').onclick = async () => {
  try { await api(path(current) + '/cancel', {}); schedule(); } catch { problem(); }
};
$('prompt').onkeydown = e => {
  if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && !matchMedia('(pointer:coarse)').matches) {
    e.preventDefault(); $('composer').requestSubmit();
  }
};
$('composer').onsubmit = async e => {
  e.preventDefault();
  const id = current, prompt = $('prompt').value;
  if (!id || (!prompt.trim() && !attachments.count()) || $('send').disabled || $('send').hidden) return;
  problem('');
  try {
    await sharedDrafts.send(id,prompt);
    schedule(true);
  } catch (err) {
    if (current === id && err.message !== '412') problem(t(({413:'limits',422:'unreadable',409:'conflict'})[err.message] || 'problem'));
  }
};
let needHistory = false, syncing = false, queued = false;
function schedule(history = false) {
  needHistory ||= history;
  if (syncing) { queued = true; return; }
  if (refreshTimer) return;
  refreshTimer = setTimeout(async () => {
    refreshTimer = null;
    syncing = true;
    const reload = needHistory;
    needHistory = false;
    try { await sync(reload); } catch { if (data) problem(); }
    finally {
      syncing = false;
      if (queued && data) schedule();
      queued = false;
    }
  }, 70);
}
async function sync(reload) {
  const seq = ++version;
  const snapshot = await api('/snapshot');
  if (seq !== version) return;
  data = snapshot;
  if (data.approvals_only && !inbox) {select(null,true);return;}
  if (!inbox && !chat(current)) { select(data.chats[0]?.id); return; }
  await render(false, reload);
}
function eventReceived(e) {
  if (!data) return;
  if (e.type === 'DraftChanged') { sharedDrafts.changed(e.chat_id,e.revision); return; }
  if (e.type === 'Resync') sharedDrafts.reconnect();
  if (e.type === 'MessageDelta' || e.type === 'RunProgress') {
    if (e.type === 'MessageDelta') drafts.set(e.run_id, (drafts.get(e.run_id) || '') + e.text);
    else {
      progress.set(e.run_id,e.stage);
      if (inbox) renderInbox();
    }
    if (current === e.chat_id) {
      const follow = nearEnd();
      const output = $('live');
      if (e.type === 'MessageDelta' && output.dataset.run === e.run_id && output.firstChild) {
        output.firstChild.appendData(e.text);
      } else {
        live();
      }
      if (follow) scroller.scrollTop = scroller.scrollHeight;
    }
    return;
  }
  if (e.type === 'RunStateChanged' && e.state !== 'Streaming' && e.state !== 'Queued') {
    drafts.delete(e.run_id); progress.delete(e.run_id);
    if (current === e.chat_id && (e.state === 'Failed' || e.state?.Failed != null)) problem(t('failed'));
  }
  schedule(e.type === 'Resync' || (e.type === 'MessageCommitted' && e.chat_id === current));
}
async function connect() {
  const url=location.origin.replace(/^http/,'ws')+'/ws/v1';
  const permit=signer ? await api('/auth/ws-ticket',{}) : null;
  if (!data) return;
  const ws=permit ? new WebSocket(url,'mesh.'+permit.ws_ticket) : new WebSocket(url);
  socket = ws;
  ws.onopen = () => {
    sharedDrafts.reconnect();
    $('app').classList.add('online');
    $('status').textContent = t('online');
    schedule(true);
  };
  ws.onmessage = e => { if (socket === ws) eventReceived(JSON.parse(e.data)); };
  ws.onclose = () => {
    $('app').classList.remove('online');
    $('status').textContent = t('offline');
    retry = setTimeout(reconnectSocket,1200);
  };
}
async function reconnectSocket() {
  try { await start(); } catch { if (data) retry=setTimeout(reconnectSocket,2000); }
}
async function start() {
  await sync(true);
  if (!data) return;
  $('login').hidden = true; $('app').hidden = false;
  scroller.scrollTop = scroller.scrollHeight;
  await connect();
}
if (pairing) { pair(pairing); pairing = null; }
else api('/auth/status').then(checkTrust).catch(e => {
  logout(); if(e.message==='keys') $('pairError').textContent=t('keys');
});
