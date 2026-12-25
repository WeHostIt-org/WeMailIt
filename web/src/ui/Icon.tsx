import type { ReactNode } from "react";

/**
 * Line icons from the approved mockup: 24 grid, 1.6 stroke, round caps and joins.
 * Stroke colour follows `currentColor`.
 */
const PATHS = {
  mail: (
    <>
      <rect x="3" y="5" width="18" height="14" rx="2" />
      <path d="m3.5 6.5 8.5 6 8.5-6" />
    </>
  ),
  calendar: (
    <>
      <rect x="3.5" y="5" width="17" height="15" rx="2" />
      <path d="M3.5 10h17M8 3v4M16 3v4" />
    </>
  ),
  contacts: (
    <>
      <circle cx="12" cy="9" r="3.5" />
      <path d="M5 19.5c1.2-3.2 3.8-4.8 7-4.8s5.8 1.6 7 4.8" />
    </>
  ),
  tasks: (
    <>
      <rect x="4" y="4" width="16" height="16" rx="2.5" />
      <path d="m8 12 3 3 5-6" />
    </>
  ),
  laptop: (
    <>
      <rect x="5" y="5" width="14" height="10" rx="1.5" />
      <path d="M3 18.5h18" />
    </>
  ),
  ban: (
    <>
      <circle cx="12" cy="12" r="8.5" />
      <path d="m6 6 12 12" />
    </>
  ),
  notes: (
    <>
      <path d="M6 3.5h9l4 4V20a.5.5 0 0 1-.5.5h-12A.5.5 0 0 1 6 20z" />
      <path d="M14.5 3.5V8H19M9 12h7M9 15.5h5" />
    </>
  ),
  settings: (
    <>
      <circle cx="12" cy="12" r="3" />
      <path d="M12 3v2.5M12 18.5V21M3 12h2.5M18.5 12H21M5.6 5.6l1.8 1.8M16.6 16.6l1.8 1.8M5.6 18.4l1.8-1.8M16.6 7.4l1.8-1.8" />
    </>
  ),
  pen: (
    <>
      <path d="M4 20h4L19 9a2.1 2.1 0 0 0-3-3L5 17z" />
      <path d="m14.5 7.5 3 3" />
    </>
  ),
  search: (
    <>
      <circle cx="11" cy="11" r="6" />
      <path d="m20 20-4.5-4.5" />
    </>
  ),
  checkCircle: (
    <>
      <circle cx="12" cy="12" r="8.5" />
      <path d="m8.5 12 2.5 2.5 4.5-5" />
    </>
  ),
  info: (
    <>
      <circle cx="12" cy="12" r="8.5" />
      <path d="M12 11v5M12 8v.1" />
    </>
  ),
  sun: (
    <>
      <circle cx="12" cy="12" r="4" />
      <path d="M12 2.5v2M12 19.5v2M2.5 12h2M19.5 12h2M5.3 5.3l1.4 1.4M17.3 17.3l1.4 1.4M5.3 18.7l1.4-1.4M17.3 6.7l1.4-1.4" />
    </>
  ),
  away: (
    <>
      <circle cx="12" cy="12" r="8.5" />
      <path d="M12 7.5V12l3 2" />
    </>
  ),
  moon: <path d="M19.5 14.5A8 8 0 0 1 9.5 4.5a8 8 0 1 0 10 10z" />,
  monitor: (
    <>
      <rect x="3" y="4.5" width="18" height="12" rx="2" />
      <path d="M9 20h6M12 16.5V20" />
    </>
  ),
  inbox: (
    <>
      <path d="M3.5 13.5 6 5h12l2.5 8.5V19a1 1 0 0 1-1 1h-15a1 1 0 0 1-1-1z" />
      <path d="M3.5 13.5H9a3 3 0 0 0 6 0h5.5" />
    </>
  ),
  inboxes: (
    <>
      <path d="M4 11.5 6 5h12l2 6.5V18a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1z" />
      <path d="M4 11.5h4.5a3.5 3.5 0 0 0 7 0H20" />
      <path d="M7 2.5h10" />
    </>
  ),
  send: <path d="M20.5 3.5 10 14M20.5 3.5 14 20.5l-4-6.5-6.5-4z" />,
  draft: (
    <>
      <path d="M6 3.5h9l4 4V20a.5.5 0 0 1-.5.5h-12A.5.5 0 0 1 6 20z" />
      <path d="m10 16 1-3 4.5-4.5 2 2L13 15z" />
    </>
  ),
  archive: (
    <>
      <rect x="3.5" y="4" width="17" height="4.5" rx="1" />
      <path d="M5 8.5V19a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V8.5M10 12.5h4" />
    </>
  ),
  spam: (
    <>
      <path d="M8.5 3.5h7l5 5v7l-5 5h-7l-5-5v-7z" />
      <path d="M12 8v5M12 16.2v.1" />
    </>
  ),
  // Mail actions (design/mockups/mail-actions.html)
  notJunk: (
    <>
      <path d="M8.5 3.5h7l5 5v7l-5 5h-7l-5-5v-7z" />
      <path d="m8.5 12 2.5 2.5 4.5-5" />
    </>
  ),
  folderMove: (
    <>
      <path d="M3.5 7a1.5 1.5 0 0 1 1.5-1.5h4.5l2 2.5H19a1.5 1.5 0 0 1 1.5 1.5V17a1.5 1.5 0 0 1-1.5 1.5H5A1.5 1.5 0 0 1 3.5 17z" />
      <path d="M8.5 13h7M13 10.5l2.5 2.5-2.5 2.5" />
    </>
  ),
  mailOpen: (
    <>
      <path d="M3.5 10 12 4.5l8.5 5.5V19a1 1 0 0 1-1 1h-15a1 1 0 0 1-1-1z" />
      <path d="m3.5 10 8.5 5.5 8.5-5.5" />
    </>
  ),
  mailDot: (
    <>
      <path d="M14 6.5H5a2 2 0 0 0-2 2V17a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-5" />
      <path d="m3.5 8 7 5 4-2.8" />
      <circle cx="18.5" cy="6.5" r="2.5" />
    </>
  ),
  minus: <path d="M6.5 12h11" />,
  stack: (
    <>
      <rect x="4" y="9" width="16" height="11" rx="2" />
      <path d="M6.5 6h11M9 3h6" />
    </>
  ),
  trash: <path d="M4.5 6.5h15M9.5 6.5V4.5h5v2M6.5 6.5l1 13a1 1 0 0 0 1 1h7a1 1 0 0 0 1-1l1-13" />,
  folder: (
    <path d="M3.5 7a1.5 1.5 0 0 1 1.5-1.5h4.5l2 2.5H19a1.5 1.5 0 0 1 1.5 1.5V17a1.5 1.5 0 0 1-1.5 1.5H5A1.5 1.5 0 0 1 3.5 17z" />
  ),
  shield: (
    <>
      <path d="M12 3 4.5 6v5.5c0 4.5 3.2 8 7.5 9.5 4.3-1.5 7.5-5 7.5-9.5V6z" />
      <path d="M12 8.5v4M12 15.5v.1" />
    </>
  ),
  flag: <path d="M5.5 21V4M5.5 4.5h11l-2.5 4 2.5 4h-11" />,
  clip: (
    <path d="m19 11.5-7 7a4.5 4.5 0 0 1-6.4-6.4l7.6-7.6a3 3 0 0 1 4.3 4.3l-7.4 7.4a1.5 1.5 0 0 1-2.1-2.1l6.6-6.6" />
  ),
  filter: <path d="M4 5.5h16l-6 7.5v5.5l-4 1.5v-7z" />,
  folderX: (
    <>
      <path d="M3.5 7a1.5 1.5 0 0 1 1.5-1.5h4.5l2 2.5H19a1.5 1.5 0 0 1 1.5 1.5V17a1.5 1.5 0 0 1-1.5 1.5H5A1.5 1.5 0 0 1 3.5 17z" />
      <path d="m10 11 4 4M14 11l-4 4" />
    </>
  ),
  grip: (
    <>
      <circle cx="9" cy="6.5" r=".9" />
      <circle cx="15" cy="6.5" r=".9" />
      <circle cx="9" cy="12" r=".9" />
      <circle cx="15" cy="12" r=".9" />
      <circle cx="9" cy="17.5" r=".9" />
      <circle cx="15" cy="17.5" r=".9" />
    </>
  ),
  stop: (
    <>
      <path d="M8.5 3.5h7l5 5v7l-5 5h-7l-5-5v-7z" />
      <path d="M9 12h6" />
    </>
  ),
  code: <path d="m8.5 7.5-5 4.5 5 4.5M15.5 7.5l5 4.5-5 4.5M13.5 5l-3 14" />,
  sort: <path d="M7 4v16M3.5 16.5 7 20l3.5-3.5M14 6h6.5M14 11h4.5M14 16h2.5" />,
  reply: (
    <>
      <path d="M10 6 4 12l6 6" />
      <path d="M4.5 12H14a6 6 0 0 1 6 6v1" />
    </>
  ),
  undo: (
    <>
      <path d="M9 6 4.5 10.5 9 15" />
      <path d="M5 10.5h9a5.5 5.5 0 0 1 0 11h-2" />
    </>
  ),
  replyAll: (
    <>
      <path d="M8 7 3 12l5 5" />
      <path d="M13 7l-5 5 5 5" />
      <path d="M8.5 12H15a5.5 5.5 0 0 1 5.5 5.5v1" />
    </>
  ),
  forward: (
    <>
      <path d="m14 6 6 6-6 6" />
      <path d="M19.5 12H10a6 6 0 0 0-6 6v1" />
    </>
  ),
  more: (
    <>
      <circle cx="5.5" cy="12" r=".9" />
      <circle cx="12" cy="12" r=".9" />
      <circle cx="18.5" cy="12" r=".9" />
    </>
  ),
  tag: (
    <>
      <path d="M3.5 12.5V4.5a1 1 0 0 1 1-1h8l8 8-9 9z" />
      <circle cx="8.5" cy="8.5" r="1.3" />
    </>
  ),
  chevronDown: <path d="m6 9 6 6 6-6" />,
  print: (
    <>
      <path d="M7 8.5V4h10v4.5" />
      <rect x="3.5" y="8.5" width="17" height="8" rx="1.5" />
      <path d="M7 14h10v6H7z" />
    </>
  ),
  refresh: (
    <>
      <path d="M19.5 12a7.5 7.5 0 0 1-13.3 4.8M4.5 12a7.5 7.5 0 0 1 13.3-4.8" />
      <path d="M18 3.5v4h-4M6 20.5v-4h4" />
    </>
  ),
  terminal: (
    <>
      <rect x="3.5" y="4.5" width="17" height="15" rx="2" />
      <path d="m7.5 9.5 3 2.5-3 2.5M12.5 15h4" />
    </>
  ),
  panelRight: (
    <>
      <rect x="3.5" y="4.5" width="17" height="15" rx="2" />
      <path d="M14.5 4.5v15M9 10l2 2-2 2" />
    </>
  ),
  download: <path d="M12 4v11M7.5 10.5 12 15l4.5-4.5M4.5 19.5h15" />,
  file: (
    <>
      <path d="M6.5 3.5h7l4 4V20a.5.5 0 0 1-.5.5h-10.5a.5.5 0 0 1-.5-.5V4a.5.5 0 0 1 .5-.5z" />
      <path d="M13.5 3.5V8h4" />
    </>
  ),
  bold: <path d="M7 4.5h6a3.5 3.5 0 0 1 0 7H7zM7 11.5h7a4 4 0 0 1 0 8H7z" />,
  expand: <path d="M14 4.5h5.5V10M10 19.5H4.5V14M19.5 4.5 13.5 10.5M4.5 19.5l6-6" />,
  phone: (
    <path d="M5 4h3.5l1.5 4-2 1.5a10 10 0 0 0 6.5 6.5l1.5-2 4 1.5V19a1.5 1.5 0 0 1-1.5 1.5A15.5 15.5 0 0 1 3.5 5.5 1.5 1.5 0 0 1 5 4z" />
  ),
  plus: <path d="M12 5v14M5 12h14" />,
  cloud: <path d="M7 18.5a4.5 4.5 0 0 1-.5-9 6 6 0 0 1 11.5 1.5 3.75 3.75 0 0 1-.5 7.5z" />,
  lock: (
    <>
      <rect x="5" y="10.5" width="14" height="10" rx="2" />
      <path d="M8.5 10.5V7.5a3.5 3.5 0 0 1 7 0v3" />
    </>
  ),
  check: <path d="m5 12.5 4.5 4.5L19 7.5" />,
  // First Time Setup and sign-in (design/mockups/first-time-setup.html)
  alert: (
    <>
      <path d="M12 4 3 19.5h18z" />
      <path d="M12 10v4.5M12 17v.1" />
    </>
  ),
  shieldCheck: (
    <>
      <path d="M12 3 4.5 6v5.5c0 4.5 3.2 8 7.5 9.5 4.3-1.5 7.5-5 7.5-9.5V6z" />
      <path d="m9 12 2 2 4-4" />
    </>
  ),
  key: (
    <>
      <circle cx="8" cy="15" r="4" />
      <path d="m11 12 8.5-8.5M16.5 6.5l2.5 2.5M14 9l2 2" />
    </>
  ),
  users: (
    <>
      <circle cx="9" cy="9" r="3.2" />
      <path d="M3.5 19c.9-3 2.9-4.5 5.5-4.5s4.6 1.5 5.5 4.5" />
      <path d="M15.5 5.9a3.2 3.2 0 0 1 0 6.2M17 14.7c1.8.5 3 1.9 3.6 4.3" />
    </>
  ),
  server: (
    <>
      <rect x="4" y="4" width="16" height="7" rx="1.5" />
      <rect x="4" y="13" width="16" height="7" rx="1.5" />
      <path d="M7.5 7.5h.1M7.5 16.5h.1M11 7.5h5.5M11 16.5h5.5" />
    </>
  ),
  palette: (
    <>
      <path d="M12 3.5a8.5 8.5 0 1 0 0 17c1.2 0 1.8-.8 1.8-1.7 0-1.3-1.1-1.6-1.1-2.7 0-.9.7-1.6 1.6-1.6h2.1a4.1 4.1 0 0 0 4.1-4.1c0-3.8-3.8-6.9-8.5-6.9z" />
      <circle cx="7.8" cy="11.5" r=".9" />
      <circle cx="10.5" cy="7.6" r=".9" />
      <circle cx="15" cy="8" r=".9" />
    </>
  ),
  copy: (
    <>
      <rect x="8.5" y="8.5" width="11" height="11" rx="1.5" />
      <path d="M15.5 8.5V6a1.5 1.5 0 0 0-1.5-1.5H6A1.5 1.5 0 0 0 4.5 6v8A1.5 1.5 0 0 0 6 15.5h2.5" />
    </>
  ),
  plug: <path d="M9 3.5v4M15 3.5v4M6.5 7.5h11V11a5.5 5.5 0 0 1-11 0zM12 16.5v4" />,
  wand: (
    <>
      <path d="m4 20 11-11M13 7l4 4" />
      <path d="M18 3v3M16.5 4.5h3M20 9v2M19 10h2M10 3v2M9 4h2" />
    </>
  ),
  chevronLeft: <path d="m15 6-6 6 6 6" />,
  arrowLeft: <path d="M19.5 12h-15M10.5 6l-6 6 6 6" />,
  arrowRight: <path d="M4.5 12h15M13.5 6l6 6-6 6" />,
  menu: <path d="M4.5 7h15M4.5 12h15M4.5 17h15" />,
  moreV: (
    <>
      <circle cx="12" cy="5.5" r=".9" />
      <circle cx="12" cy="12" r=".9" />
      <circle cx="12" cy="18.5" r=".9" />
    </>
  ),
  chevronRight: <path d="m9 6 6 6-6 6" />,
  x: <path d="m6.5 6.5 11 11M17.5 6.5l-11 11" />,
  xCircle: (
    <>
      <circle cx="12" cy="12" r="8.5" />
      <path d="m9 9 6 6M15 9l-6 6" />
    </>
  ),
  helpCircle: (
    <>
      <circle cx="12" cy="12" r="8.5" />
      <path d="M9.6 9.5a2.5 2.5 0 0 1 4.8.9c0 1.7-2.4 2.1-2.4 3.6M12 16.9v.1" />
    </>
  ),
  italic: <path d="M10.5 4.5h8M5.5 19.5h8M14.5 4.5l-5 15" />,
  underline: <path d="M7 4.5v6a5 5 0 0 0 10 0v-6M5.5 20h13" />,
  list: (
    <>
      <path d="M9.5 7h10M9.5 12h10M9.5 17h10" />
      <circle cx="5" cy="7" r=".9" />
      <circle cx="5" cy="12" r=".9" />
      <circle cx="5" cy="17" r=".9" />
    </>
  ),
  listNum: (
    <path d="M10 7h10M10 12h10M10 17h10M4.5 5.5l1-.5v4M4 14.5c.3-.6.9-1 1.5-1 .9 0 1.4.6 1.2 1.3-.2.7-2.7 2.2-2.7 2.7h2.8" />
  ),
  link: (
    <>
      <path d="M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1" />
      <path d="M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1" />
    </>
  ),
  quote: (
    <path d="M5 18V13.5a5 5 0 0 1 4-5M5 13.5h4V18H5zM14 18V13.5a5 5 0 0 1 4-5M14 13.5h4V18h-4z" />
  ),
  clear: <path d="M4.5 5.5h11M10 5.5 7.5 18.5M14 14l5.5 5.5M19.5 14 14 19.5" />,
  popout: (
    <path d="M14 4.5h5.5V10M19.5 4.5 11 13M18 14v4.5a1 1 0 0 1-1 1H5.5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1H10" />
  ),
  dock: (
    <>
      <rect x="3.5" y="4.5" width="17" height="15" rx="2" />
      <path d="M12 4.5v15M16.5 9.5 14 12l2.5 2.5" />
    </>
  ),
  upload: <path d="M12 15V4M7.5 8.5 12 4l4.5 4.5M4.5 19.5h15" />,
  loader: <path d="M12 3.5a8.5 8.5 0 1 1-8.5 8.5" />,
  image: (
    <>
      <rect x="3.5" y="4.5" width="17" height="15" rx="2" />
      <circle cx="9" cy="9.5" r="1.6" />
      <path d="m4 17 5-4.5 3.5 3 3-2.5 4.5 4" />
    </>
  ),
  imageOff: (
    <>
      <path d="M8 4.5h10.5a2 2 0 0 1 2 2V17M19 19.4a2 2 0 0 1-.5.1h-13a2 2 0 0 1-2-2v-11a2 2 0 0 1 1-1.7" />
      <path d="m4 17 5-4.5 3.5 3" />
      <path d="m3.5 3.5 17 17" />
    </>
  ),
  arrowUp: <path d="M12 19V5.5M6.5 11 12 5.5l5.5 5.5" />,
  arrowDown: <path d="M12 5v13.5M6.5 13 12 18.5l5.5-5.5" />,
  cloudOff: (
    <>
      <path d="M7 18.5a4.5 4.5 0 0 1-.5-9 6 6 0 0 1 1.2-2.4M10.5 5.3A6 6 0 0 1 18 11a3.75 3.75 0 0 1 1.8 6.4M16 18.5H7" />
      <path d="m4 4 16 16" />
    </>
  ),
  external: (
    <path d="M14 4.5h5.5V10M19.5 4.5 11 13M18 14v4.5a1 1 0 0 1-1 1H5.5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1H10" />
  ),
  signOut: (
    <>
      <path d="M14 4.5H6a1.5 1.5 0 0 0-1.5 1.5v12A1.5 1.5 0 0 0 6 19.5h8" />
      <path d="M10 12h10M16.5 8.5 20 12l-3.5 3.5" />
    </>
  ),
  clock: (
    <>
      <circle cx="12" cy="12" r="8.5" />
      <path d="M12 7.5V12l3 2" />
    </>
  ),
  pin: (
    <>
      <path d="M12 21s-6.5-6-6.5-11a6.5 6.5 0 0 1 13 0c0 5-6.5 11-6.5 11z" />
      <circle cx="12" cy="10" r="2.3" />
    </>
  ),
  repeat: (
    <path d="M4.5 11V9.5a3 3 0 0 1 3-3h11M15.5 3.5l3 3-3 3M19.5 13v1.5a3 3 0 0 1-3 3h-11M8.5 20.5l-3-3 3-3" />
  ),
  repeatOne: (
    <>
      <path d="M4.5 11V9.5a3 3 0 0 1 3-3h11M15.5 3.5l3 3-3 3M19.5 13v1.5a3 3 0 0 1-3 3h-11M8.5 20.5l-3-3 3-3" />
      <circle cx="12" cy="12" r="1.6" />
    </>
  ),
  text: <path d="M5 6.5h14M5 11h14M5 15.5h9" />,
  bell: (
    <>
      <path d="M6.5 16.5V11a5.5 5.5 0 0 1 11 0v5.5l1.5 2H5z" />
      <path d="M10 20.5a2 2 0 0 0 4 0" />
    </>
  ),
  globe: (
    <>
      <circle cx="12" cy="12" r="8.5" />
      <path d="M3.5 12h17M12 3.5c2.5 2.5 3.5 5.5 3.5 8.5s-1 6-3.5 8.5c-2.5-2.5-3.5-5.5-3.5-8.5s1-6 3.5-8.5z" />
    </>
  ),
  /** Two contacts made one (Merge, Find Duplicates). */
  merge: <path d="M6.5 4.5 12 10l5.5-5.5M12 10v9.5" />,
  // Administration · Mailcow (design/mockups/mailcow-control.html)
  at: (
    <>
      <circle cx="12" cy="12" r="3.5" />
      <path d="M15.5 12v1.3a2.6 2.6 0 0 0 5.2 0V12a8.7 8.7 0 1 0-3.4 6.9" />
    </>
  ),
  quarantine: (
    <>
      <path d="M12 3.5 5 6v5.5c0 4.2 2.9 7.6 7 9 4.1-1.4 7-4.8 7-9V6z" />
      <path d="M12 8.5v4.5M12 15.8v.1" />
    </>
  ),
  queue: (
    <>
      <path d="M4 12h11M11 7.5l4.5 4.5-4.5 4.5" />
      <path d="M19.5 5v14" />
    </>
  ),
  log: (
    <>
      <rect x="4.5" y="3.5" width="15" height="17" rx="2" />
      <path d="M8 8h8M8 12h8M8 16h5" />
    </>
  ),
  history: (
    <>
      <path d="M4.5 12a7.5 7.5 0 1 0 2.2-5.3M4.5 4.5v4h4" />
      <path d="M12 8v4.5l3 1.5" />
    </>
  ),
  gauge: (
    <>
      <path d="M4 16a8 8 0 1 1 16 0" />
      <path d="m12 16 3.5-5" />
    </>
  ),
  power: (
    <>
      <path d="M12 3.5v8" />
      <path d="M7 6.5a7.5 7.5 0 1 0 10 0" />
    </>
  ),
  eye: (
    <>
      <path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z" />
      <circle cx="12" cy="12" r="3" />
    </>
  ),
  /** Passkeys and security keys (design/mockups/passkeys.html). */
  passkey: (
    <>
      <circle cx="9" cy="8" r="3.5" />
      <path d="M3 19.5c.9-3 3.2-4.6 6-4.6 1.2 0 2.3.3 3.2.8" />
      <circle cx="17" cy="13.5" r="2.5" />
      <path d="M17 16v4.5M17 18.5h1.8" />
    </>
  ),
  usbKey: (
    <>
      <rect x="8" y="8.5" width="8" height="12" rx="2" />
      <path d="M10 8.5V4h4v4.5M11 5.8h.1M13 5.8h.1" />
      <circle cx="12" cy="14.5" r="1.6" />
    </>
  ),
  pencil: (
    <>
      <path d="M4 20h4L19 9l-4-4L4 16z" />
      <path d="m13.5 6.5 4 4" />
    </>
  ),
  pause: (
    <>
      <circle cx="12" cy="12" r="8.5" />
      <path d="M10 9v6M14 9v6" />
    </>
  ),
  sync: (
    <path d="M19.5 12a7.5 7.5 0 0 1-13 5.1M4.5 12a7.5 7.5 0 0 1 13-5.1M17.5 3.5v3.4h-3.4M6.5 20.5v-3.4h3.4" />
  ),
} satisfies Record<string, ReactNode>;

/** "logo" is the app's own mark: full-colour artwork rather than a line icon. */
export type IconName = keyof typeof PATHS | "logo";

interface IconProps {
  name: IconName;
  size?: "sm" | "md" | "lg";
  className?: string;
  /** Accessible name. Without one the icon is decorative and hidden from assistive tech. */
  label?: string;
}

export function Icon({ name, size = "md", className, label }: IconProps) {
  const classes = ["icon", size === "md" ? "" : size, className ?? ""].filter(Boolean).join(" ");
  if (name === "logo") {
    return (
      <img
        className={classes}
        src="/icons/icon-64.png"
        alt={label ?? ""}
        {...(label ? {} : { "aria-hidden": true })}
      />
    );
  }
  return (
    <svg
      className={classes}
      viewBox="0 0 24 24"
      focusable="false"
      {...(label ? { role: "img", "aria-label": label } : { "aria-hidden": true })}
    >
      {PATHS[name]}
    </svg>
  );
}
