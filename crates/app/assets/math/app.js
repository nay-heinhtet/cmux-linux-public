// cmux math viewer. Query: ?chat=<session .jsonl> or ?md=<markdown file>
(() => {
  const params = new URLSearchParams(location.search);
  const chatFile = params.get("chat");
  const cwd = params.get("cwd");
  const token = params.get("k");
  const auth = token ? "&k=" + encodeURIComponent(token) : "";
  const mdFile = params.get("md");
  const chatEl = document.getElementById("chat");
  const statusEl = document.getElementById("status");
  const titleEl = document.getElementById("title");
  const toolsBox = document.getElementById("toggle-tools");
  toolsBox.checked = localStorage.getItem("showTools") === "1";

  const OPEN = "\uE000", CLOSE = "\uE001";    // math placeholders
  const COPEN = "\uE002", CCLOSE = "\uE003";  // code placeholders
  const esc = s => s.replace(/[&<>]/g, c => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;" }[c]));

  // Turn Markdown with $...$ / $$...$$ into safe HTML with typeset math.
  function render(md) {
    const code = [], math = [];
    const stash = (arr, v, o = OPEN, c = CLOSE) => o + (arr.push(v) - 1) + c;
    const stashCode = v => stash(code, v, COPEN, CCLOSE);
    // 1. Hide code so its dollar signs are left alone.
    md = md.replace(/```[\s\S]*?```|~~~[\s\S]*?~~~/g, m => stashCode(m));
    md = md.replace(/`[^`\n]+`/g, m => stashCode(m));
    // 2. Pull math out so Markdown does not touch _, *, \ inside it.
    const grab = (display) => (_, body) => stash(math, { display, body });
    md = md.replace(/\$\$([\s\S]+?)\$\$/g, grab(true));
    md = md.replace(/\\\[([\s\S]+?)\\\]/g, grab(true));
    md = md.replace(/\\\(([\s\S]+?)\\\)/g, grab(false));
    md = md.replace(/\$(?!\s)((?:\\.|[^$\\\n])+?)(?<!\s)\$(?!\d)/g, grab(false));
    // 3. Put code back, run Markdown, sanitize.
    md = md.replace(new RegExp(COPEN + "(\\d+)" + CCLOSE, "g"), (m, i) => code[+i]);
    let html = DOMPurify.sanitize(marked.parse(md, { gfm: true }));
    // 4. Typeset math after sanitizing so KaTeX markup is kept.
    return html.replace(new RegExp(OPEN + "(\\d+)" + CLOSE, "g"), (m, i) => {
      const item = math[+i];
      if (!item) return m;
      try {
        return katex.renderToString(item.body, {
          displayMode: item.display, throwOnError: false });
      } catch (e) {
        return `<span class="math-err">${esc(item.body)}</span>`;
      }
    });
  }

  function nearBottom() {
    return innerHeight + scrollY >= document.documentElement.scrollHeight - 80;
  }

  function show(turns) {
    const stick = nearBottom();
    const frag = document.createDocumentFragment();
    const lim = +params.get("max") || turns.length;
    for (const t of turns.slice(0, lim)) {
      const div = document.createElement("div");
      div.className = "turn " + t.role;
      if (t.role === "tool") div.innerHTML = `<b>${esc(t.name)}</b> ${esc(t.text)}`;
      else div.innerHTML = render(t.text);
      frag.appendChild(div);
    }
    chatEl.replaceChildren(frag);
    if (stick) scrollTo(0, document.documentElement.scrollHeight);
  }

  let lastMtime = 0;
  async function load(force) {
    const target = chatFile || mdFile;
    const follow = !target && params.has("follow");
    if (!target && !follow) {
      statusEl.textContent = "add ?chat=<file.jsonl>, ?md=<file.md> or ?follow=1";
      return;
    }
    const sel = target ? "file=" + encodeURIComponent(target)
      : "cwd=" + encodeURIComponent(cwd || "");
    try {
      const m = await (await fetch("/api/mtime?" + sel + auth)).json();
      if (m.error) { statusEl.textContent = m.error; return; }
      if (!force && m.mtime === lastMtime) return;
      const tools = toolsBox.checked ? 1 : 0;
      const asChat = !mdFile;
      const url = asChat
        ? `/api/transcript?${sel}&tools=${tools}${auth}`
        : `/api/md?${sel}${auth}`;
      const data = await (await fetch(url)).json();
      lastMtime = data.mtime;
      show(asChat ? data.turns : [{ role: "assistant", text: data.text }]);
      titleEl.textContent = data.name || (target || "chat").split("/").pop();
      statusEl.textContent = "updated " + new Date().toLocaleTimeString();
    } catch (e) {
      statusEl.textContent = "error: " + e.message;
    }
  }

  toolsBox.addEventListener("change", () => {
    localStorage.setItem("showTools", toolsBox.checked ? "1" : "0");
    load(true);
  });
  load(true).then(() => { if (!params.has("top")) scrollTo(0, document.documentElement.scrollHeight); });
  setInterval(() => load(false), 1000);
})();
