const cal="await S(1500);await C(/Send And Receive/);await S(800);await C(/Calendar/,'.rail button');await S(500);await C(/Find Calendars/);await S(3000);";
const tree=sel=>`(()=>{const o=[];const w=(e,d)=>{if(d>6||o.length>90)return;o.push(' '.repeat(d)+e.tagName.toLowerCase()+'.'+(e.getAttribute('class')||'').split(' ').join('.')+(e.children.length?'':' "'+e.textContent.slice(0,24)+'"'));if(e.tagName!=='svg')[...e.children].slice(0,7).forEach(c=>w(c,d+1))};document.querySelectorAll(${JSON.stringify(sel)}).forEach(e=>w(e,0));return o.join('\\n')})()`;
const PH="await S(1500);await C(/^Sync|Sync Now|Send And Receive/,'.appbar button');await S(1200);";
const HEAD="const h=document.createElement('div');h.className='phone-head';h.innerHTML='<p>All Inboxes.</p><p>7 Unread.</p>';const w=document.querySelector('.status-line-wrap')||document.querySelector('.appbar');w.before(h);";
export const list=[
 {name:"calendar",fake:"mailbox",run:cal,dump:tree(".cal-pane,.cal-tools")},
 {name:"contacts",fake:"mailbox",run:"await S(800);await C(/Contacts/,'.rail button');await S(1500);await C(/Lena Hoffmann/,'.c-row');await S(500)",dump:tree(".c-list-head,.c-card,.c-detail")},
 {name:"settings",fake:"mailbox",run:"await C(/Settings/,'.rail button');document.querySelector('.desktop-settings__nav').classList.add('on-dark')",dump:tree(".settings-shell,.app>main")},
 {name:"composer",fake:"mailbox",run:"await C(/Send And Receive/);await S(800);await C(/New Message/);await S(1200)",dump:tree(".composer,.reader")},
 {name:"people",fake:"mailcow",run:"document.querySelector('.account-btn').click();await S(300);await C(/^Administration/);await S(400);await C(/^\\s*People/);await S(600)",dump:tree(".page-inner")},
 {name:"setup",fake:"setup",run:"await S(300)"},
 {name:"sso",fake:"sso-admin",run:"document.querySelector('.account-btn').click();await S(300);await C(/^Administration/);await S(400);await C(/^\\s*Single Sign-On/);await S(600)"},
 {name:"two",fake:"sample",size:[900,800],run:""},
 {name:"phone-mail",fake:"mailbox",size:[390,844],scale:2,run:PH+HEAD},
 {name:"phone-read",fake:"mailbox",size:[390,844],scale:2,run:PH+"await C(/Quarterly Numbers/,'.msg, .conv, [role=option]');await S(800)"},
 {name:"phone-menu",fake:"mailbox",size:[390,844],scale:2,run:PH+HEAD+"await C(/^Folders|Menu/,'.appbar button');await S(500)"},
 {name:"phone-write",fake:"mailbox",size:[390,844],scale:2,run:PH+"await C(/New Message/,'.fab');await S(900)"},
 {name:"phone-calendar",fake:"mailbox",size:[390,844],scale:2,run:PH+"await C(/^Folders|Menu/,'.appbar button');await C(/Calendar/,'.drawer-module');await S(600);await C(/Find Calendars/);await S(3000);const h=document.createElement('div');h.className='phone-head';h.innerHTML='<p>Agenda.</p><p>25 Dec – 7 Jan</p>';document.querySelector('.p-chips').before(h);document.querySelector('.calendar .appbar-title').style.visibility='hidden'"},
];
