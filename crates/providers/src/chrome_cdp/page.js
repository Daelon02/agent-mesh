async ({action, selectors: s, thread, model, prompt, images = []}) => {
  const origin = new URL(s.home).origin;
  if (location.origin !== origin) {
    if (action === "ready" && location.href === "about:blank") return "loading";
    return {error: "origin"};
  }

  const visible = el => el.getClientRects().length && getComputedStyle(el).visibility !== "hidden";
  const enabled = el => !el.disabled && el.getAttribute("aria-disabled") !== "true";
  const all = css => css ? Array.from(document.querySelectorAll(css)).filter(visible) : [];
  const first = css => all(css).find(enabled);
  const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
  const waitFor = async (find, attempts = 30) => {
    for (let i = 0; i < attempts; i++) {
      if (window.__meshCancelled) return;
      const found = find();
      if (found) return found;
      await pause(100);
    }
  };
  const current = () => location.pathname.startsWith(s.thread_path)
    ? location.pathname.slice(s.thread_path.length).split("/")[0] || null : null;

  if (action === "stop") {
    window.__meshCancelled = true;
    if (window.__meshTurn) first(s.stop)?.click();
    return true;
  }
  if (first(s.login)) return {error: "login"};
  if (action === "ready") {
    if (thread && (current() !== thread || !all(s.assistant).length)) return "loading";
    if (!thread && current()) return {error: "thread"};
    return first(s.composer) ? "ready" : "loading";
  }
  if (thread && current() !== thread) return {error: "thread"};

  if (action === "models" || (action === "submit" && model)) {
    const picker = await waitFor(() => first(s.model_picker));
    if (!picker) return {error: "picker"};
    picker.click();
    const items = () => all(s.model_options).filter(el =>
      enabled(el) && el !== picker && !el.matches("[aria-haspopup='menu']") &&
      !el.closest("[aria-disabled='true']"));
    const identity = el => {
      const name = (el.innerText || el.getAttribute("aria-label") || "").trim().split("\n")[0];
      const id = el.dataset.modelId || el.dataset.value || el.dataset.testid || name;
      return {id, name: name || id};
    };
    const models = new Map();
    const collect = () => {
      for (const el of items()) {
        const item = identity(el);
        if (!item.id) continue;
        if (model === item.id) { el.click(); return true; }
        models.set(item.id, item);
      }
      return false;
    };
    await waitFor(() => items().length || first(s.more_models));
    let selected = collect();
    const menus = all(s.more_models).filter(enabled);
    for (const menu of menus) {
      if (selected || !menu.isConnected || window.__meshCancelled) break;
      menu.dispatchEvent(new PointerEvent("pointermove", {bubbles: true, pointerType: "mouse"}));
      await pause(180);
      if (menu.getAttribute("aria-expanded") !== "true" && menu.dataset.state !== "open") menu.click();
      await waitFor(() => items().some(el => !models.has(identity(el).id)), 8);
      selected = collect();
      if (!selected) document.activeElement?.dispatchEvent(new KeyboardEvent("keydown", {key:"ArrowLeft", bubbles:true}));
    }
    if (action === "models") return models.size ? Array.from(models.values()) : {error:"picker"};
    if (!selected) return {error:"model"};
    await pause(180);
  }

  if (action === "submit") {
    const input = await waitFor(() => first(s.composer));
    if (!input || first(s.stop) || window.__meshCancelled) return {error:"composer"};
    if (current() !== thread) return {error:"thread"};
    const field = input instanceof HTMLTextAreaElement || input instanceof HTMLInputElement;
    if ((field ? input.value : input.innerText).trim()) return {error:"draft"};
    input.focus();
    // Use the site's own paste/upload path and require a visible receipt per
    // image before clicking Send. Never touch the system clipboard.
    const previews = () => all(s.attachment_preview || 'button[aria-label*="remove" i], [data-testid*="remove-file"], button[aria-label*="видалити" i]');
    const before = images.length ? previews().length : 0;
    if (images.length) {
      const files = new DataTransfer();
      for (const [i, image] of images.entries()) {
        const bytes = Uint8Array.from(atob(image.data), c => c.charCodeAt(0));
        const ext = image.media_type === "image/png" ? "png" : "jpg";
        files.items.add(new File([bytes], "image-" + i + "." + ext, {type: image.media_type}));
      }
      input.dispatchEvent(new ClipboardEvent("paste", {clipboardData: files, bubbles: true, cancelable: true}));
      if (!await waitFor(() => previews().length >= before + images.length)) return {error:"upload"};
    }
    if (field) {
      const setter = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value").set;
      setter.call(input, prompt);
      input.dispatchEvent(new Event("input", {bubbles:true}));
    } else if (!input.isContentEditable || !document.execCommand("insertText", false, prompt)) {
      return {error:"composer"};
    }
    const send = await waitFor(() => first(s.submit), images.length ? 100 : 30);
    if (images.length && previews().length < before + images.length) return {error:"upload"};
    if (!send || window.__meshCancelled || current() !== thread) return {error:"submit"};
    window.__meshTurn = {previous: all(s.assistant).length, completed: all(s.finished).length, text: ""};
    send.click();
    return true;
  }

  if (action === "snapshot" && window.__meshTurn) {
    const {previous, completed, text: oldText} = window.__meshTurn;
    const replies = all(s.assistant);
    const latest = replies.length > previous ? replies.at(-1) : null;
    const text = latest?.innerText || oldText;
    const change = text.startsWith(oldText)
      ? {delta: text.slice(oldText.length)}
      : {replacement: text};
    window.__meshTurn.text = text;
    return {
      thread: current(),
      change,
      streaming: !!first(s.stop) || !!latest?.closest("[data-is-streaming='true']"),
      finished: all(s.finished).length > completed
    };
  }
  return {error:"state"};
}
