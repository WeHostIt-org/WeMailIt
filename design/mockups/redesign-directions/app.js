/* The mockup frame: compare, open one direction, switch screen and theme. */
const V = { dir: "compare", scr: "mail", t: "dark", fit: true };
const S = { sel: "m1", read: {} };
const $ = id => document.getElementById(id);
const appHTML = d => `<div class="app d-${d.id} v-${V.scr}" data-t="${V.t}">${d[V.scr](S)}</div>`;
const readHash = () => {
  const m = /^#(compare|[a-z]+)-(mail|admin)-(dark|light)$/.exec(location.hash);
  if (m && (m[1] === "compare" || DIRS.some(d => d.id === m[1]))) { V.dir = m[1]; V.scr = m[2]; V.t = m[3]; }
};
const size = () => {
  document.querySelectorAll(".th").forEach(t => { t.firstElementChild.style.transform = `scale(${t.clientWidth / 1440})`; });
  const f = $("fit"); if (!f) return;
  const w = $("stage").clientWidth, h = $("stage").clientHeight;
  const aw = Math.max(1400, w), k = V.fit ? Math.min(1, w / aw) : 1, ah = Math.max(780, w < 1000 ? 875 : h / k);
  f.style.cssText = `width:${aw}px;height:${ah}px;transform:scale(${k})`;
  $("stage").style.overflowY = ah * k > h + 1 ? "auto" : "";
};
const draw = () => {
  const one = DIRS.find(d => d.id === V.dir);
  $("dirs").innerHTML = [{ id: "compare", name: "Compare All" }, ...DIRS].map(d => `<button type="button" data-d="${d.id}" aria-pressed="${d.id === V.dir}">${d.name}</button>`).join("");
  document.querySelectorAll("[data-s]").forEach(b => b.setAttribute("aria-pressed", b.dataset.s === V.scr));
  document.querySelectorAll("[data-t0]").forEach(b => b.setAttribute("aria-pressed", b.dataset.t0 === V.t));
  $("act").hidden = !one; $("act").setAttribute("aria-pressed", !V.fit);
  $("stage").className = one && !V.fit ? "actual" : "";
  $("stage").innerHTML = one ? `<div id="fit">${appHTML(one)}</div>`
    : `<div id="cmp"><h1>Seven Directions For WeMailIt</h1><p>Each one is a live mockup with the same sample mail, so only the design differs. Open one, then switch between Mail and Administration, dark and light. You can also mix them, such as one direction's colours with another's layout. All names are fictional.</p><div class="cg">${DIRS.map(d => `<article class="cc"><div class="th"><div inert>${appHTML(d)}</div><button type="button" data-d="${d.id}" aria-label="Open ${d.name}"></button></div><h2>${d.name}</h2><p class="fr">${d.from}</p><p>${d.idea}</p><p><b>Signature:</b> ${d.move}</p><p><b>Trade-off:</b> ${d.risk}</p></article>`).join("")}</div></div>`;
  size();
};
const go = () => { const h = `#${V.dir}-${V.scr}-${V.t}`; if (location.hash !== h) location.hash = h; else draw(); };
document.addEventListener("click", e => {
  const b = e.target.closest("button"); if (!b) return;
  if (b.dataset.d) { V.dir = b.dataset.d; go(); }
  else if (b.dataset.s) { V.scr = b.dataset.s; go(); }
  else if (b.dataset.t0) { V.t = b.dataset.t0; go(); }
  else if (b.id === "act") { V.fit = !V.fit; draw(); }
  else if (b.dataset.m) {
    const y = document.querySelector("#fit .rows,#fit .lanes,#fit .grid").scrollTop;
    S.sel = b.dataset.m; S.read[b.dataset.m] = 1; draw();
    document.querySelector("#fit .rows,#fit .lanes,#fit .grid").scrollTop = y;
    document.querySelector(`#fit [data-m="${S.sel}"]`).focus({ preventScroll: true });
  }
});
addEventListener("hashchange", () => { readHash(); draw(); });
addEventListener("resize", size);
readHash(); draw();
