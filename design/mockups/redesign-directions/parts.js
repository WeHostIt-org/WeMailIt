/* Pieces shared by the directions. S is the state: { sel, read }. */
const ic = (n, c = "") => `<svg class="ic ${c}" aria-hidden="true"><use href="#i-${n}"/></svg>`;
const wm = `<span class="wm">We<i>Mail</i><b>It</b></span>`;
const logo = () => `<svg class="logo" viewBox="0 0 64 64" role="img" aria-label="WeMailIt"><use href="#wmbox"/></svg>`;
const av = (p, c = "") => `<span class="av k${p[2]} ${c}" aria-hidden="true">${p[1]}</span>`;
const pbox = (p, un, c = "") => `<svg class="pbox k${p[2]} ${un ? "un" : "rd"} ${c}" viewBox="0 0 64 64" aria-hidden="true"><use href="#pbox"/></svg>`;
const tag = t => t ? `<span class="tag k${TAGC[t]}">${t}</span>` : "";
const btn = (l, i = "", c = "") => `<button type="button" class="btn ${c}">${i ? ic(i) : ""}<span>${l}</span></button>`;
const ib = (i, l) => `<button type="button" class="ib" aria-label="${l}" title="${l}">${ic(i)}</button>`;
const marks = m => `${m.files ? ic("clip", "s") : ""}${m.flag ? ic("flag", "s flg") : ""}`;
const searchBox = `<label class="search">${ic("search")}<input type="text" placeholder="Search Mail And Events" aria-label="Search"><kbd>Ctrl K</kbd></label>`;
const unread = (m, S) => m.un && !S.read[m.id];
const row = (m, S, inner, c = "") => `<button type="button" class="row ${unread(m, S) ? "un" : ""} ${S.sel === m.id ? "on" : ""} ${c}" data-m="${m.id}" ${S.sel === m.id ? 'aria-current="true"' : ""}>${inner}</button>`;
const cur = S => MAIL.find(m => m.id === S.sel);
const nUn = S => MAIL.filter(m => unread(m, S)).length;
const conv = S => S.sel === "m1" ? THREAD : [{ p: cur(S).p, when: DAYS[cur(S).day][0] + " " + cur(S).time, to: "To Dana Reyes", body: ["Hi Dana,", cur(S).pre, "Thanks,<br>" + cur(S).p[0]] }];
const who = S => S.sel === "m1" ? "Tomas Lindqvist, Hiro Tanaka, You" : cur(S).p[0];
const files = S => {
  if (!cur(S).files) return "";
  const f = S.sel === "m1" ? FILES : [["PDF", "attachment.pdf", "240 KB"]];
  return `<div class="files">${f.map(x => `<button type="button" class="file"><b>${x[0]}</b><span>${x[1]}<small>${x[2]}</small></span></button>`).join("")}</div>`;
};
const msg = (x, S, bare) => x.short
  ? `<article class="msg short">${av(x.p)}<div class="mh"><strong>${x.p[0]}</strong><span class="line">${x.short}</span></div><time>${x.when}</time></article>`
  : `<article class="msg">${av(x.p)}<div class="mh"><strong>${x.p[0]}</strong><span class="to">${x.to}</span></div><time>${x.when}</time><div class="mb">${x.body.map(b => `<p>${b}</p>`).join("")}${!bare && (x.files || S.sel !== "m1") ? files(S) : ""}</div></article>`;
const tools = `<div class="tools" role="toolbar" aria-label="Message Actions">${btn("Reply", "reply")}${btn("Reply All", "reply-all")}${btn("Forward", "forward")}<span class="sp"></span>${ib("archive", "Archive")}${ib("trash", "Delete")}${ib("tag", "Tag")}${ib("flag", "Flag")}${ib("more", "More")}</div>`;
const reply = S => `<div class="reply"><input type="text" aria-label="Quick Reply" placeholder="Reply to ${cur(S).p[0]}">${ib("bold", "Format")}${ib("clip", "Attach")}${btn("Send", "send", "pri")}</div>`;
const fold = (f, on, c = "") => `<button type="button" class="fd ${on ? "on" : ""} ${c}" ${on ? 'aria-current="page"' : ""}>${ic(f[0])}<span>${f[1]}</span>${f[2] ? `<em class="${isNaN(f[2]) ? "held" : ""}">${f[2]}</em>` : ""}</button>`;
const allIn = S => fold(["inboxes", "All Inboxes", nUn(S)], 1);
const folders = S => `${allIn(S)}${fold(["flag", "Flagged", 3])}<h3>dana.reyes@example.com</h3>${FOLD.map((f, i) => fold(f, 0, i > 6 ? "sub" : "")).join("")}<h3>dana@example.org</h3>${FOLD2.map(f => fold(f)).join("")}`;
const tags = Object.keys(TAGC).map(t => `<button type="button" class="fd k${TAGC[t]}"><i class="dot"></i><span>${t}</span></button>`).join("");
const contact = S => { const p = cur(S).p; return `<div class="who">${av(p, "xl")}<strong>${p[0]}</strong><span>${p === PEOPLE.tl ? "Systems Engineer, Infrastructure" : "In Your Contacts"}</span><div class="wb">${ib("mail", "Write")}${ib("phone", "Call")}${ib("calendar", "Meet")}</div></div>`; };
const agenda = `<h3>Coming Up Together</h3><ul class="ag">${EVENTS.map(e => `<li><span class="d"><b>${e[1]}</b>${e[0]}</span><span><strong>${e[2]}</strong><small>${e[3]}</small></span></li>`).join("")}</ul>`;
const recent = `<h3>Recent Conversations</h3><ul class="rc"><li>Backup Retention Policy<time>12 Nov</time></li><li>SOGo Calendar Sharing<time>6 Nov</time></li><li>Rack Inventory Update<time>29 Oct</time></li></ul>`;
const byDay = f => DAYS.map((d, i) => f(d, MAIL.filter(m => m.day === i))).join("");
const when = m => (m.day ? DAYS[m.day][1] + " " : "") + m.time;
const std = (m, face = "") => `${face}<span class="rw"><span class="r1"><strong>${m.p[0]}</strong>${m.n ? `<em>${m.n}</em>` : ""}<time>${when(m)}</time></span><span class="r2">${m.sub}</span><span class="r3"><span>${m.pre}</span>${marks(m)}</span></span>`;
const modTabs = on => MODS.map(m => `<button type="button" class="md ${m[1] === on ? "on" : ""}" title="${m[1]}">${ic(m[0])}<span>${m[1]}</span></button>`).join("");
const gear = on => `<button type="button" class="md ${on ? "on" : ""}" title="Settings">${ic("settings")}<span>${on ? "Admin" : "Settings"}</span></button>`;
const me = av(PEOPLE.dr, "me");
const sync = `<span class="st good sync">${ic("check-circle", "s")}All Accounts Synced</span>`;
const chips = `<div class="chips"><button type="button" class="chip on">All</button><button type="button" class="chip">Unread</button><button type="button" class="chip">Flagged</button><button type="button" class="chip">Files</button></div>`;

/* Administration */
const adminNav = ADMIN.map(g => `<h3>${g[0]}</h3>${g[1].map(p => fold(p, p[1] === "Mailcow")).join("")}`).join("");
const adminTabs = `<div class="tabs" role="tablist">${TABS.map((t, i) => `<button type="button" role="tab" aria-selected="${i === 1}">${t}${i === 4 ? "<em>5</em>" : ""}</button>`).join("")}</div>`;
const st = k => `<span class="st ${STATE[k][2]}">${ic(STATE[k][0], "s")}${STATE[k][1]}</span>`;
const pct = b => Math.round(b[2] / b[3] * 100);
const gb = b => `<small>${b[2].toFixed(1)} of ${b[3]} GB</small>`;
const meter = b => `<span class="mt ${pct(b) > 90 ? "hi" : ""}"><i style="width:${pct(b)}%"></i></span>`;
const blocks = (n, hi) => `<span class="blocks ${hi ? "hi" : ""}">${Array.from({ length: 10 }, (_, i) => `<i class="${i < n ? "f" : ""}"></i>`).join("")}</span>`;
const adminTools = `<div class="atools"><label class="search">${ic("search")}<input type="text" placeholder="Search Mailboxes" aria-label="Search Mailboxes"></label><select aria-label="State"><option>All States</option></select><select aria-label="Domain"><option>example.com</option></select><span class="sp"></span>${btn("Refresh", "refresh")}${btn("Add Mailbox", "plus", "pri")}</div>`;
const table = (quota = b => meter(b) + gb(b), face = () => "") => `<div class="tw"><table><thead><tr><th>Mailbox</th><th>Person</th><th>Storage</th><th>Last Sign-In</th><th>State</th><th><span class="vh">Actions</span></th></tr></thead><tbody>${BOXES.map((b, i) => `<tr class="${i === 3 ? "on" : ""}"><th scope="row"><span class="mbx">${face(b, i)}<span>${b[0]}<small>@example.com</small></span></span></th><td>${b[1] || '<span class="mu">Nobody</span>'}</td><td class="q">${quota(b)}</td><td>${b[4]}</td><td>${st(b[5])}</td><td class="act">${ib("more", "More Actions For " + b[0])}</td></tr>`).join("")}</tbody></table></div>`;
const needs = `<ul class="needs">${NEEDS.map(n => `<li>${ic(n[0])}<span><strong>${n[1]}</strong><small>${n[2]}</small></span>${btn(n[3])}</li>`).join("")}</ul>`;
const stats = `<dl class="stats">${STATS.map(s => `<div><dt>${s[0]}</dt><dd>${s[1]} <small>${s[2]}</small></dd></div>`).join("")}</dl>`;
const aStatus = `<div class="ast"><span class="st good">${ic("check-circle", "s")}Mailcow Is Answering</span><span class="mu">Changes allowed. Read 1 minute ago.</span></div>`;

/* The sign-in screen's field of points, drawn still from a fixed seed. */
const sky = (() => {
  const w = 1440, h = 900; let s = 7;
  const r = () => (s = s * 16807 % 2147483647) / 2147483647;
  const p = Array.from({ length: 125 }, () => [r() * w, r() * h, .7 + r() * 1.6]);
  const l = p.flatMap((a, i) => p.slice(i + 1).map(b => [a, b, Math.hypot(a[0] - b[0], a[1] - b[1])])).filter(x => x[2] < 120);
  return `<svg class="sky" viewBox="0 0 ${w} ${h}" preserveAspectRatio="xMidYMid slice" aria-hidden="true">${l.map(([a, b, d]) => `<path d="M${a[0] | 0} ${a[1] | 0}L${b[0] | 0} ${b[1] | 0}" opacity="${(1 - d / 120).toFixed(2)}"/>`).join("")}${p.map(a => `<circle cx="${a[0] | 0}" cy="${a[1] | 0}" r="${a[2].toFixed(1)}"/>`).join("")}</svg>`;
})();
