/* The seven directions: words, the mail window, and Administration > Mailcow. */
const brand = `<div class="br">${logo()}${wm}</div>`;
const newMail = btn("New Message", "pen", "pri wide");
const dayList = (S, face) => byDay((d, ms) => `<h2>${d[0]}</h2>${ms.map(m => row(m, S, std(m, face(m)))).join("")}`);
const thread = S => conv(S).map(x => msg(x, S)).join("");
const LANES = [
  ["People", "Not a list or a machine", m => !m.tag && m.p[2] !== 6],
  ["Project Harbor", "Tag", m => m.tag === "Project Harbor"],
  ["Money And Contracts", "Tags: Finance, Legal", m => m.tag === "Finance" || m.tag === "Legal"],
  ["Everything Else", "No rule matched", m => m.tag === "Design" || (!m.tag && m.p[2] === 6)]
];
const ALANES = [["Needs Attention", 3, b => b[5] === "full"], ["Active", 46, b => b[5] === "ok" || b[5] === "none"], ["Sign-In Blocked", 1, b => b[5] === "off"]];

const DIRS = [
{ id: "sky", name: "Night Field", from: "Your sign-in screen, carried inside",
  idea: "The field of points, the large two-tone headline and the single cyan button move into the whole app. Lists float on one continuous night sky instead of sitting in boxes.",
  move: "The people in a conversation become a constellation that shows how they connect.",
  risk: "Closest to today's colours, so it is the smallest jump.",
  mail: S => `${sky}<aside class="side">${brand}${newMail}<nav class="mods">${modTabs("Mail")}</nav><div class="fds">${folders(S)}</div></aside>
    <section class="list"><header><h1>All Inboxes.<span>${nUn(S)} Unread.</span></h1>${chips}</header><div class="rows">${dayList(S, m => av(m.p))}</div></section>
    <main class="read">${tools}<div class="scroll"><h1>${cur(S).sub}</h1><p class="psub">${tag(cur(S).tag)}${who(S)}</p>${thread(S)}</div>${reply(S)}</main>
    <aside class="ctx"><div class="top">${searchBox}${me}</div>${S.sel === "m1" ? `<svg class="cst" viewBox="0 0 280 200" role="img" aria-label="People in this conversation: Tomas, Hiro and you"><path d="M140 104L58 62M140 104L226 74M140 104L104 178M58 62L226 74"/><circle class="k1" cx="58" cy="62" r="25"/><circle class="k4" cx="226" cy="74" r="19"/><circle class="you" cx="140" cy="104" r="28"/><circle class="gh" cx="104" cy="178" r="6"/><text x="58" y="67">TL</text><text x="226" y="79">HT</text><text x="140" y="109">You</text><text class="nm" x="58" y="26">Tomas</text><text class="nm" x="226" y="44">Hiro</text><text class="nm" x="178" y="183">Infrastructure</text></svg>` : contact(S)}${agenda}${recent}</aside>`,
  admin: () => `${sky}<aside class="side">${brand}<nav class="mods">${modTabs("")}</nav><div class="fds">${adminNav}</div></aside>
    <main class="adm"><header><h1>Mailcow.<span>3 Things To Look At.</span></h1><div class="flow"><div>${ic("server")}<b>Your Mailcow</b><small>Answering</small></div><i></i><div class="mid">${ic("mail")}<b>WeMailIt</b><small>Changes Allowed</small></div><i></i><div>${ic("people")}<b>Your People</b><small>47 Linked</small></div></div></header>${adminTabs}<div class="cols"><section>${adminTools}${table()}</section><aside><h2>Needs Attention</h2>${needs}</aside></div></main>` },

{ id: "post", name: "Magenta Post", from: "National post offices and their bold colour",
  idea: "The magenta from your 3D box becomes the whole frame, not a small detail. Heavy, tight headlines and solid colour, with cyan kept for what is new.",
  move: "The date is the landmark. A huge day number hangs beside its mail, like a postmark.",
  risk: "The loudest colour here. You would see a lot of magenta every day.",
  mail: S => `<header class="bar">${brand}<nav class="mods">${modTabs("Mail")}${gear()}</nav>${searchBox}${me}</header>
    <aside class="side">${newMail}<div class="fds">${folders(S)}</div>${sync}</aside>
    <section class="list"><header><h1>All Inboxes</h1>${chips}</header><div class="rows">${byDay((d, ms) => `<div class="day"><div class="num"><b>${d[2]}</b>${d[1]}</div><div>${ms.map(m => row(m, S, std(m))).join("")}</div></div>`)}</div></section>
    <main class="read"><div class="scroll"><h1>${cur(S).sub}</h1><div class="ppl">${av(cur(S).p)}<span><strong>${who(S)}</strong><small>${S.sel === "m1" ? "Next together: Sprint Planning, Thu 10:00" : "In Your Contacts"}</small></span>${tag(cur(S).tag)}</div>${tools}${thread(S)}</div>${reply(S)}</main>`,
  admin: () => `<header class="bar">${brand}<nav class="mods">${modTabs("")}${gear(1)}</nav>${searchBox}${me}</header><aside class="side"><div class="fds">${adminNav}</div>${sync}</aside>
    <main class="adm"><header><h1>Mailcow</h1>${aStatus}</header><div class="big"><div><b>48</b><span>Mailboxes<small>of 100</small></span></div><div><b>412</b><span>GB Given Out<small>of 800</small></span></div><div class="hot"><b>3</b><span>Held In Quarantine<small>Oldest 2 days</small></span></div><div class="hot"><b>2</b><span>Waiting In Queue<small>Since 8:12</small></span></div></div>${adminTabs}${adminTools}${table()}</main>` },

{ id: "pixel", name: "Pixel Depot", from: "Your 3D pixel box logo",
  idea: "The logo's world becomes the interface: stepped corners, chunky keys that press down, and small 3D parcels. Reading text stays clean and modern.",
  move: "Every message is a parcel. Full colour means unread, and it empties to an outline once you read it.",
  risk: "The most playful. It says less \"business\" to a new customer.",
  mail: S => `<nav class="rail">${logo()}${modTabs("Mail")}<span class="sp"></span>${gear()}</nav>
    <aside class="side">${newMail}<div class="fds">${folders(S)}</div><div class="cap"><span>Storage</span>${blocks(3)}<small>3.2 of 10 GB</small></div></aside>
    <section class="list"><header><h1>All Inboxes</h1><em class="cnt">${nUn(S)} New</em><span class="sp"></span>${ib("filter", "Filter")}${ib("sort", "Sort")}</header><div class="rows">${dayList(S, m => pbox(m.p, unread(m, S)))}</div></section>
    <main class="read"><div class="topb">${searchBox}${sync}${me}</div><div class="scroll"><div class="ttl">${pbox(cur(S).p, 1, "xl")}<div><h1>${cur(S).sub}</h1><p class="psub">${tag(cur(S).tag)}${who(S)}</p></div></div>${tools}${thread(S)}</div>${reply(S)}</main>`,
  admin: () => `<nav class="rail">${logo()}${modTabs("")}<span class="sp"></span>${gear(1)}</nav><aside class="side"><div class="fds">${adminNav}</div></aside>
    <main class="adm"><header><h1>Mailcow</h1>${aStatus}</header>${needs}${adminTabs}${adminTools}${table(b => blocks(Math.round(pct(b) / 10), pct(b) > 90) + gb(b), (b, i) => pbox(["", "", i % 6 + 1], b[5] !== "none"))}</main>` },

{ id: "letter", name: "Letter Room", from: "Good stationery and quiet reading",
  idea: "Reading comes first. Folders tuck into one menu at the top, so the message gets the width, a proper reading typeface and room to breathe.",
  move: "Files, people and dates sit in the margin, beside the message they belong to.",
  risk: "Folders are one click further away. If you file a lot, you may want the tree pinned open.",
  mail: S => `<header class="bar">${brand}<button type="button" class="pick">${ic("inboxes")}<span>All Inboxes</span>${ic("chevron-down", "s")}</button><nav class="fav"><button type="button">Flagged<em>3</em></button><button type="button">Drafts<em>2</em></button><button type="button">Sent</button><button type="button">Quarantine<em>3</em></button></nav><span class="sp"></span>${searchBox}${btn("New Message", "pen", "pri")}</header>
    <nav class="rail">${modTabs("Mail")}<span class="sp"></span>${gear()}${me}</nav>
    <section class="list"><div class="rows">${dayList(S, () => "")}</div></section>
    <main class="read"><div class="scroll"><div class="page"><h1>${cur(S).sub}</h1><p class="psub">${tag(cur(S).tag)}${who(S)}</p>${conv(S).map((x, i, a) => `<div class="pair">${msg(x, S, 1)}<aside>${i === a.length - 1 ? files(S) : ""}${S.sel === "m1" && i === 1 ? `<div class="note">${ic("calendar", "s")}<span><strong>Mailcow Cutover Window</strong><small>Sat 21, 22:00 to 02:00</small></span></div>` : ""}</aside></div>`).join("")}</div></div><div class="foot">${reply(S)}${ib("archive", "Archive")}${ib("trash", "Delete")}${ib("forward", "Forward")}${ib("more", "More")}</div></main>`,
  admin: () => `<header class="bar">${brand}<button type="button" class="pick">${ic("server")}<span>Mailcow</span>${ic("chevron-down", "s")}</button><nav class="fav">${["People", "Devices", "Two-Step Verification", "Single Sign-On", "General"].map(x => `<button type="button">${x}</button>`).join("")}</nav></header>
    <nav class="rail">${modTabs("")}<span class="sp"></span>${gear(1)}${me}</nav>
    <main class="adm"><div class="lead"><h1>Mailcow Is Answering, And Three Things Need A Look</h1>${needs}</div>${adminTabs}${adminTools}${table()}</main>` },

{ id: "route", name: "Route Lines", from: "Metro maps in midnight enamel",
  idea: "Each mail account is a coloured line. You follow it from the folders, through the list and into the conversation, so you always know which account you are in.",
  move: "A conversation is a route. Past messages are stations, and the meetings still to come are the next stops.",
  risk: "More drawing around the text. It needs discipline to stay calm with many accounts.",
  mail: S => `<aside class="side">${brand}${newMail}<div class="fds">${allIn(S)}<div class="ln l1"><h3>dana.reyes@example.com</h3>${FOLD.map((f, i) => fold(f, 0, i > 6 ? "sub" : "")).join("")}</div><div class="ln l2"><h3>dana@example.org</h3>${FOLD2.map(f => fold(f)).join("")}</div></div></aside>
    <section class="list"><nav class="mods">${modTabs("Mail")}${gear()}</nav><header><h1>All Inboxes</h1><span class="key"><i class="l1"></i>example.com<i class="l2"></i>example.org</span></header><div class="rows">${byDay((d, ms) => `<h2>${d[0]}</h2>${ms.map(m => row(m, S, `<i class="stn"></i>` + std(m), "l" + m.acc)).join("")}`)}</div></section>
    <main class="read l${cur(S).acc}"><div class="topb">${searchBox}${sync}${me}</div><div class="scroll"><h1>${cur(S).sub}</h1><p class="psub">${tag(cur(S).tag)}${who(S)}</p>${tools}<div class="rt">${conv(S).map(x => `<div class="stop"><i class="stn"></i>${msg(x, S)}</div>`).join("")}<div class="stop here"><i class="stn"></i>${reply(S)}</div>${S.sel === "m1" ? EVENTS.map(e => `<div class="stop next"><i class="stn"></i><span class="ev"><b>${e[0]} ${e[1]}</b><strong>${e[2]}</strong><small>${e[3]}</small></span></div>`).join("") : ""}</div></div></main>`,
  admin: () => `<aside class="side">${brand}<div class="fds">${ADMIN.map((g, i) => `<div class="ln l${[2, 3, 1][i]}"><h3>${g[0]}</h3>${g[1].map(p => fold(p, p[1] === "Mailcow")).join("")}</div>`).join("")}</div></aside>
    <main class="adm"><nav class="mods">${modTabs("")}${gear(1)}</nav><header><h1>Mailcow</h1>${aStatus}</header>
    <svg class="map" viewBox="0 0 1130 168" role="img" aria-label="How mail travels: Internet, Spam Check, Delivery, 48 Mailboxes. 3 messages are held in quarantine and 2 wait in the queue."><path class="p1" d="M40 56H1090"/><path class="p2" d="M330 56L396 122H540"/><path class="p3" d="M690 56L756 122H900"/><circle cx="40" cy="56" r="9"/><circle cx="330" cy="56" r="13"/><circle cx="690" cy="56" r="13"/><circle cx="1090" cy="56" r="13"/><circle class="w" cx="540" cy="122" r="11"/><circle class="w" cx="900" cy="122" r="11"/><text x="28" y="27">Internet</text><text x="330" y="27" class="m">Spam Check</text><text x="690" y="27" class="m">Delivery</text><text x="1104" y="27" class="e">48 Mailboxes</text><text x="562" y="119">Quarantine</text><text class="sm" x="562" y="140">3 Held, Oldest 2 Days</text><text x="922" y="119">Queue</text><text class="sm" x="922" y="140">2 Waiting Since 8:12</text></svg>
    ${adminTabs}${adminTools}${table()}</main>` },

{ id: "sort", name: "Sorting Room", from: "Pigeonholes and post-office yellow",
  idea: "Mail arrives already sorted. Instead of one long list, your tags and saved searches sit side by side, each in its own compartment.",
  move: "Label plates. Each compartment shows its name, its count and the rule that fills it.",
  risk: "The biggest change in how the inbox works. The normal list would stay as a second view.",
  mail: S => `<header class="bar">${brand}<nav class="mods">${modTabs("Mail")}${gear()}</nav>${searchBox}${btn("New Message", "pen", "pri")}${me}</header>
    <div class="board"><header><button type="button" class="pick">${ic("inboxes")}<span>All Inboxes</span>${ic("chevron-down", "s")}</button><div class="chips"><button type="button" class="chip on">Sorted</button><button type="button" class="chip">List</button></div><span class="sp"></span>${btn("Add Compartment", "plus")}</header><div class="lanes">${LANES.map(l => { const ms = MAIL.filter(l[2]), u = ms.filter(m => unread(m, S)).length; return `<section class="lane"><div class="plate"><strong>${l[0]}</strong><em>${u ? u + " New" : "All Read"}</em><small>${l[1]}</small></div>${ms.map(m => row(m, S, std(m))).join("")}</section>`; }).join("")}</div></div>
    <main class="read">${tools}<div class="scroll"><h1>${cur(S).sub}</h1><p class="psub">${tag(cur(S).tag)}${who(S)}</p>${thread(S)}</div>${reply(S)}</main>`,
  admin: () => `<header class="bar">${brand}<nav class="mods">${modTabs("")}${gear(1)}</nav>${searchBox}${me}</header><aside class="side"><div class="fds">${adminNav}</div></aside>
    <main class="adm"><header><h1>Mailcow</h1>${aStatus}</header>${adminTabs}${adminTools}<div class="lanes">${ALANES.map((l, i) => `<section class="lane"><div class="plate"><strong>${l[0]}</strong><em>${l[1]}</em></div><div class="cards">${BOXES.filter(l[2]).map(b => `<div class="card"><span class="ct"><strong>${b[0]}</strong>${st(b[5])}</span><small>${b[1] || "Nobody linked"}. Last sign-in: ${b[4]}</small>${meter(b)}${gb(b)}</div>`).join("")}${i ? "" : NEEDS.slice(1).map(n => `<div class="card"><strong>${n[1]}</strong><small>${n[2]}</small>${btn(n[3])}</div>`).join("")}</div>${i === 1 ? btn("Show 40 More") : ""}</section>`).join("")}</div></main>` },

{ id: "graph", name: "Graphite Workspace", from: "WeManageIt's layout with eM Client's full table",
  idea: "The straight, professional answer. WeManageIt's labelled sidebar, area switcher and facts panel, with eM Client's sortable columns on top and the message below.",
  move: "One workspace across both products. Learn WeManageIt and you already know WeMailIt.",
  risk: "The most familiar, so also the least surprising.",
  mail: S => `<aside class="side">${brand}${newMail}<div class="fds">${folders(S)}<h3>Tags</h3>${tags}</div></aside>
    <header class="bar"><button type="button" class="pick">${ic("mail")}<span>Mail</span>${ic("chevron-down", "s")}</button>${searchBox}<span class="sp"></span>${sync}${ib("calendar", "Calendar")}${ib("settings", "Settings")}${me}</header>
    <main class="work"><div class="hd"><h1>All Inboxes</h1>${tools}</div><div class="tabs" role="tablist"><button type="button" role="tab" aria-selected="true">All<em>11</em></button><button type="button" role="tab" aria-selected="false">Unread<em>${nUn(S)}</em></button><button type="button" role="tab" aria-selected="false">Flagged<em>3</em></button><button type="button" role="tab" aria-selected="false">With Files<em>4</em></button></div>
    <div class="grid"><div class="gh"><span></span><span>From</span><span>Subject</span><span>Tag</span><span>Received ${ic("chevron-down","s")}</span></div>${MAIL.map(m => row(m, S, `<i class="ud"></i><strong>${m.p[0]}</strong><span class="r2"><b>${m.sub}</b> ${m.pre}</span><span>${tag(m.tag)}</span><time>${marks(m)}${when(m)}</time>`)).join("")}</div>
    <section class="read"><div class="scroll"><h1>${cur(S).sub}</h1>${conv(S).slice().reverse().map(x => msg(x, S)).join("")}</div>${reply(S)}</section></main>
    <aside class="ctx">${contact(S)}${agenda}${recent}</aside>`,
  admin: () => `<aside class="side">${brand}<div class="fds">${adminNav}</div></aside><header class="bar"><button type="button" class="pick">${ic("settings")}<span>Administration</span>${ic("chevron-down", "s")}</button>${searchBox}<span class="sp"></span>${ib("mail", "Mail")}${ib("calendar", "Calendar")}${me}</header>
    <main class="adm"><header><h1>Mailcow</h1>${aStatus}</header>${stats}${adminTabs}${adminTools}<div class="cols"><section>${table()}</section><aside><h2>lena.brandt</h2>${st("full")}<dl><dt>Person</dt><dd>Lena Brandt</dd><dt>Storage</dt><dd>9.4 of 10 GB${meter(BOXES[3])}</dd><dt>Last Sign-In</dt><dd>Tue 15:04</dd><dt>Aliases</dt><dd>design@example.com</dd></dl>${btn("Change Quota")}${btn("Reset Password")}</aside></div></main>` }
];
