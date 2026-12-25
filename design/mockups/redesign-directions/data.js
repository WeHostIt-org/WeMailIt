/* Sample content shared by every direction. All names are fictional. */
const PEOPLE = {
  tl: ["Tomas Lindqvist", "TL", 1], ao: ["Ada Okafor", "AO", 2], mv: ["Marguerite Vance", "MV", 3], ci: ["Build Bot", "BB", 6],
  ht: ["Hiro Tanaka", "HT", 4], lb: ["Lena Brandt", "LB", 5], fl: ["Fernhill Public Library", "FL", 6], pn: ["Priya Natarajan", "PN", 1],
  jp: ["Juno Park", "JP", 2], sw: ["Sam Whitfield", "SW", 4], dr: ["Dana Reyes", "DR", 5], nc: ["Northgate Credit Union", "NC", 6]
};
/* id, person, time, subject, preview, tag, unread, flag, files, count, account, day */
const MAIL = [
  ["m1", "tl", "9:42", "Mailcow Cutover Weekend: Final Checklist", "Attached the updated checklist and the DNS export. The rollback plan is in the doc.", "Project Harbor", 0, 1, 3, 3, 1, 0],
  ["m2", "ao", "9:15", "Invoice 4471 for October Hosting", "Please find the October invoice attached. Payment terms are net 30.", "Finance", 1, 0, 1, 0, 1, 0],
  ["m3", "mv", "8:51", "Lunch Thursday?", "The new noodle place on Alder Street finally opened. Does Thursday at 12:30 work for you?", "", 1, 0, 0, 0, 2, 0],
  ["m4", "ci", "8:03", "Nightly Build Passed: wemail-core 812", "All 1,284 tests passed in 6m 12s. Artifacts are available for 14 days.", "", 0, 0, 0, 0, 1, 0],
  ["m5", "ht", "17:20", "Re: DKIM Key Rotation Schedule", "New 2048-bit selector is published. The old key stays live until the 30th.", "Project Harbor", 1, 1, 0, 5, 1, 1],
  ["m6", "lb", "15:04", "Design Review Notes: Composer Toolbar", "Summary from today: keep formatting collapsed by default, move templates into the menu.", "Design", 1, 0, 1, 0, 1, 1],
  ["m7", "fl", "11:32", "Your Reserved Items Are Ready", "2 items are waiting at the Fernhill branch. Pick up by Saturday, 21 November.", "", 0, 0, 0, 0, 2, 1],
  ["m8", "pn", "9:10", "Invitation: Sprint Planning, Thu 10:00", "Accepted. Room Juniper. The agenda is in the shared notes.", "Project Harbor", 0, 0, 0, 0, 1, 1],
  ["m9", "jp", "16:48", "Contract Draft v3: Support Renewal", "Redlines from legal are in section 4. Could you confirm the SLA numbers?", "Legal", 1, 1, 1, 0, 1, 2],
  ["m10", "sw", "10:26", "Re: Spam Filter Thresholds", "Dropping the reject score to 12 cut quarantine volume by about a third.", "Project Harbor", 0, 0, 0, 2, 1, 2],
  ["m11", "nc", "7:30", "Your November Statement Is Available", "Sign in to online banking to view your statement. We never ask for passwords by email.", "Finance", 1, 0, 0, 0, 2, 2]
].map(a => ({ id: a[0], p: PEOPLE[a[1]], time: a[2], sub: a[3], pre: a[4], tag: a[5], un: a[6], flag: a[7], files: a[8], n: a[9], acc: a[10], day: a[11] }));
const DAYS = [["Today", "Wed", "18"], ["Yesterday", "Tue", "17"], ["Monday", "Mon", "16"]];
const TAGC = { "Project Harbor": 1, Finance: 2, Design: 5, Legal: 4, Family: 3 };
const FOLD = [["inbox", "Inbox", 4], ["draft", "Drafts", 2], ["send", "Sent"], ["archive", "Archive"], ["spam", "Junk", 14], ["trash", "Trash"], ["shield", "Quarantine", "3 Held"], ["folder", "Harbor Migration", 2], ["folder", "Vendor Contracts"], ["folder", "Receipts"]];
const FOLD2 = [["inbox", "Inbox", 2], ["draft", "Drafts"], ["send", "Sent"], ["folder", "Running Club"]];
const MODS = [["mail", "Mail"], ["calendar", "Calendar"], ["contacts", "Contacts"], ["tasks", "Tasks"], ["notes", "Notes"]];
const FILES = [["PDF", "cutover-checklist-v4.pdf", "612 KB"], ["CSV", "dns-records-export.csv", "18 KB"], ["DOC", "rollback-plan.docx", "804 KB"]];
const EVENTS = [["Thu", "19", "Sprint Planning", "10:00 to 11:00, Room Juniper"], ["Fri", "20", "Cutover Dry Run", "14:00 to 15:30, Video Call"], ["Sat", "21", "Mailcow Cutover Window", "22:00 to 02:00, On Call"]];
const THREAD = [
  { p: PEOPLE.tl, when: "Mon 16:05", to: "To Hiro Tanaka, Dana Reyes", short: "Kicking off the thread for the cutover. Draft checklist below, please add anything I missed." },
  { p: PEOPLE.ht, when: "Tue 18:47", to: "To Tomas Lindqvist, Dana Reyes", body: ["Two additions from the DNS side: we should drop the TTL on the MX records to 300 by Thursday, and I'd like the new DKIM selector <code>wm2026</code> published before the switch rather than after.", "I can be on call Saturday night until 02:00."] },
  { p: PEOPLE.tl, when: "Today 9:42", to: "To Dana Reyes, Cc Hiro Tanaka", files: 1, body: ["Hi Dana,", "Attached the updated checklist with Hiro's DNS changes folded in, plus the current record export so we have a clean baseline. If delivery tests fail by 23:30 we flip MX back and replay the queue.", "Could you confirm the maintenance notice goes out to all users on Thursday morning? Once that's done I think we're ready."] }
];
/* address, person, used, quota, last sign-in, state */
const BOXES = [
  ["ada.okafor", "Ada Okafor", 3.1, 10, "Today 8:58", "ok"], ["dana.reyes", "Dana Reyes", 3.2, 10, "Today 9:44", "ok"], ["hiro.tanaka", "Hiro Tanaka", 6.7, 10, "Today 7:20", "ok"],
  ["lena.brandt", "Lena Brandt", 9.4, 10, "Tue 15:04", "full"], ["build-bot", "", 0.4, 5, "Never", "none"], ["juno.park", "Juno Park", 1.8, 10, "Mon 16:48", "ok"],
  ["sam.whitfield", "Sam Whitfield", 4.0, 10, "2 Nov", "off"], ["tomas.lindqvist", "Tomas Lindqvist", 5.5, 10, "Today 9:42", "ok"]
];
const STATE = { ok: ["check-circle", "Active", "good"], full: ["alert", "Almost Full", "warn"], none: ["info", "No Person Linked", "mut"], off: ["lock", "Sign-In Blocked", "bad"] };
const NEEDS = [["alert", "lena.brandt Is Almost Full", "9.4 GB of 10 GB used", "Change Quota"], ["shield", "3 Messages Held In Quarantine", "The oldest has waited 2 days", "Review"], ["queue", "2 Messages Waiting In The Queue", "mx.partner.example is silent since 8:12", "Open Queue"]];
const STATS = [["Mailboxes", "48", "of 100"], ["Storage Given Out", "412 GB", "of 800 GB"], ["Aliases", "63", "of 200"], ["Held In Quarantine", "3", "messages"], ["Waiting In Queue", "2", "messages"]];
const TABS = ["Overview", "Mailboxes", "Aliases And Domains", "App Passwords", "Quarantine And Queue", "Logs", "Changes", "Connection"];
const ADMIN = [["People", [["people", "People"], ["laptop", "Devices"]]], ["Sign-In", [["shield", "Two-Step Verification"], ["key", "Single Sign-On"]]], ["Mail Server", [["server", "Mailcow"], ["settings", "General"]]]];
