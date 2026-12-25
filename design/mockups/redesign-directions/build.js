// Joins the parts into one page: node build.js
const fs = require("fs"), path = require("path");
const here = f => fs.readFileSync(path.join(__dirname, f), "utf8");
const src = ["main-window", "mailcow-control"].map(f => here(`../${f}.html`)).join("");
const seen = {};
for (const m of src.matchAll(/<symbol id="(i-[^"]+)"[\s\S]*?<\/symbol>/g)) seen[m[1]] ??= m[0];
const used = [...new Set([...(here("parts.js") + here("dirs.js") + here("data.js")).matchAll(/"([a-z-]+)"/g)].map(m => "i-" + m[1]))];
const icons = Object.keys(seen).filter(k => used.includes(k)).map(k => seen[k]).join("\n");
const box = here("box.svg").replace(/^<svg[^>]*>(<title>.*?<\/title>)?/, "").replace(/<\/svg>\s*$/, "");
const parcel = box.replace(/#000000/, "var(--o)").replace(/#444143/, "var(--b2)").replace(/#141414/, "var(--b2)").replace(/#f331c5/, "var(--b1)").replace(/#ffffff/, "var(--b3)").replace(/#00cbea/, "var(--b3)");
const html = `<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><title>WeMailIt · Redesign Directions Mockup</title>
<meta name="claude:search" content="Seven clickable design directions for the WeMailIt email client: Night Field, Magenta Post, Pixel Depot, Letter Room, Route Lines, Sorting Room and Graphite Workspace. Compare them side by side, then open one to see its mail window and its Mailcow administration page in dark and light.">
<meta name="viewport" content="width=device-width,initial-scale=1">
<link rel="preconnect" href="https://fonts.googleapis.com"><link rel="preconnect" href="https://fonts.gstatic.com" crossorigin>
<link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Archivo:wdth,wght@62..125,400..900&family=Barlow+Condensed:wght@600;700&family=Barlow:wght@400;500;600;700&family=Figtree:wght@400..700&family=Lexend:wght@300..700&family=Newsreader:opsz,wght@6..72,400..700&family=Overpass:wght@400..900&family=Pixelify+Sans:wght@400..700&family=Press+Start+2P&family=Red+Hat+Text:wght@400..700&display=swap">
<style>
${here("base.css")}${here("dirs.css")}</style></head><body>
<svg width="0" height="0" style="position:absolute" aria-hidden="true"><defs>
${icons}
<symbol id="wmbox" viewBox="0 0 64 64">${box}</symbol>
<symbol id="pbox" viewBox="0 0 64 64">${parcel}</symbol>
</defs></svg>
<nav class="mock" aria-label="Mockup"><div class="g" id="dirs"></div><span class="sp"></span><div class="g"><button type="button" data-s="mail">Mail</button><button type="button" data-s="admin">Administration</button></div><div class="g"><button type="button" data-t0="dark">Dark</button><button type="button" data-t0="light">Light</button></div><button type="button" id="act">Actual Size</button></nav>
<div id="stage"></div>
<script>
{
${here("data.js")}${here("parts.js")}${here("dirs.js")}${here("app.js")}}
</script></body></html>
`;
fs.writeFileSync(path.join(__dirname, "../redesign-directions.html"), html);
const miss = [...html.matchAll(/ic\("([a-z-]+)"/g)].map(m => m[1]).filter(n => !seen["i-" + n]);
console.log("bytes", html.length, "missing icons:", [...new Set(miss)].join(" ") || "none");
