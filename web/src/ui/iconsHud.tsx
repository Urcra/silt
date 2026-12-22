// Retro HUD / tactical console icon set (16x16, angular mitered geometry).
// Every Silt icon name has a matching entry here so `icons.style: "hud"` swaps
// the entire interface coherently without leaving mixed styles behind.

import type { ReactNode } from 'react'
import type { IconName } from './icons'

export const HUD_PATHS = {
  // Stacked telemetry bars with active indicator tick
  thread: <path d="M2 3.5h12M2 8h9M2 12.5h6M13 7.5v1h1v-1z" />,
  // Angular bus merge with diamond nodes
  merge: <path d="M4 2 5.5 3.5 4 5 2.5 3.5zM4 11l1.5 1.5L4 14l-1.5-1.5zM12 6.5 13.5 8 12 9.5 10.5 8zM4 5v6M4 5.5 6.5 8h4" />,
  // Angular bus branch
  branch: (
    <path d="M4.5 2 6 3.5 4.5 5 3 3.5zM4.5 11 6 12.5 4.5 14 3 12.5zM11.5 3.5 13 5 11.5 6.5 10 5zM4.5 5v6M11.5 6.5V8L6.5 10.5H4.5" />
  ),
  // Chamfered hopper tray
  inbox: <path d="M2 9.5 4 3h8l2 6.5V13H2zM2 9.5h3.5l1 1.5h3l1-1.5H14" />,
  // Targeting reticle + diagonal handle
  search: <path d="M7 2.5 10.5 4.5v4L7 10.5 3.5 8.5v-4zM7 5.5v2M6 6.5h2M10 10l4 4" />,
  // Octagonal bezel with an angular bearing needle
  compass: <path d="M5.5 2h5L14 5.5v5L10.5 14h-5L2 10.5v-5zM10.5 5.5 9 9 5.5 10.5 7 7z" />,
  // Hexagonal MAGI core unit with visor slit
  agent: <path d="M8 1.5 13.5 4.75v6.5L8 14.5 2.5 11.25v-6.5zM5 7h6M6.5 10h3" />,
  // Sharp console monitor with prompt
  terminal: <path d="M1.5 3h13v10h-13zM4.5 6.5 7 8.5l-2.5 2M8.5 10.5h3" />,
  // Sharp military check
  check: <path d="M2.5 8.5 6 12l7.5-8" />,
  // Crosshair X
  x: <path d="M3.5 3.5 12.5 12.5M12.5 3.5 3.5 12.5" />,
  // Reticle cross
  plus: <path d="M8 2.5v11M2.5 8h11" />,
  chevronDown: <path d="M3.5 5.5 8 10.5l4.5-5" />,
  chevronLeft: <path d="M10.5 3.5 5.5 8l5 4.5" />,
  expand: <path d="M9.5 2H14v4.5M6.5 14H2V9.5M14 2 9 7M2 14l5-5" />,
  collapse: <path d="M14 2 9.5 6.5M9.5 2.5v4h4M2 14l4.5-4.5M6.5 13.5v-4h-4" />,
  download: <path d="M8 2v8.5M4.5 7 8 10.5 11.5 7M2.5 13.5h11v-2" />,
  reload: <path d="M13.5 8V4.5L10.5 2H5.5L2.5 5v6l3 3h5l2-1.5M13.5 2v3.5H10" />,
  code: <path d="M5.5 4 1.5 8l4 4M10.5 4l4 4-4 4M9 3.5 7 12.5" />,
  chevronRight: <path d="M5.5 3.5 10.5 8l-5 4.5" />,
  play: <path d="M4.5 3v10l8.5-5z" />,
  stop: <path d="M3.5 3.5h9v9h-9z" />,
  // Bold NERV hazard triangle
  alert: <path d="M8 1.75 14.5 13.5h-13zM8 6v3.5M8 11.5h.01" />,
  // Octagonal info badge
  info: <path d="M5.5 2h5L14 5.5v5L10.5 14h-5L2 10.5v-5zM8 7.5v3.5M8 5h.01" />,
  // Geometric starburst
  sun: (
    <path d="M8 5 11 8l-3 3-3-3zM8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2M3.2 3.2 4.6 4.6M11.4 11.4l1.4 1.4M3.2 12.8l1.4-1.4M11.4 4.6l1.4-1.4" />
  ),
  // Faceted crescent
  moon: <path d="M12.5 10.5 9.5 13.5h-4L2.5 10.5v-5l3-3H8L6 5.5v4l2.5 2.5h4z" />,
  monitor: <path d="M1.5 2.5h13v8.5h-13zM5.5 13.5h5M8 11v2.5" />,
  copy: <path d="M5.5 5.5h8v8.5h-8zM2.5 10.5V2.5h8" />,
  more: <path d="M3 7h2v2H3zM7 7h2v2H7zM11 7h2v2h-2z" />,
  fork: (
    <path d="M3.5 2 5 3.5 3.5 5 2 3.5zM12.5 2 14 3.5 12.5 5 11 3.5zM8 11 9.5 12.5 8 14 6.5 12.5zM3.5 5v2.5L8 9.5l4.5-2V5M8 9.5V11" />
  ),
  graph: (
    <path d="M4.5 2 6 3.5 4.5 5 3 3.5zM4.5 11 6 12.5 4.5 14 3 12.5zM11.5 4.5 13 6 11.5 7.5 10 6zM4.5 5v6M11.5 7.5V9L4.5 11" />
  ),
  laptop: <path d="M3 3h10v7H3zM1 12.5h14" />,
  phone: <path d="M4.5 1.5h7v13h-7zM6.5 12h3" />,
  // Faceted network relay cloud
  cloud: <path d="M3.5 12.5h9.5l1.5-2V8.5L12.5 7H11L9 4H6L4 6.5H2.5L1.5 8.5v2z" />,
  // Octagonal timer
  clock: <path d="M5.5 2h5L14 5.5v5L10.5 14h-5L2 10.5v-5zM8 4.5V8l2.5 1.5" />,
  lock: <path d="M2.5 7h11v7.5h-11zM5 7V4.5L6.5 3h3L11 4.5V7M8 10v2" />,
  shield: <path d="M8 1.5 13.5 3.5v4.5L8 14.5 2.5 8V3.5z" />,
  shieldCheck: <path d="M8 1.5 13.5 3.5v4.5L8 14.5 2.5 8V3.5zM5.5 7.75 7.25 9.5l3.25-3.5" />,
  shieldAlert: <path d="M8 1.5 13.5 3.5v4.5L8 14.5 2.5 8V3.5zM8 5v3M8 10.25h.01" />,
  handoff: <path d="M2 8h11M8.5 3.5 13 8l-4.5 4.5M2 5.5v5" />,
  link: <path d="M6.5 9.5 4 12 2 10l2.5-2.5M9.5 6.5 12 4l2 2-2.5 2.5M5.5 10.5l5-5" />,
  comment: <path d="M2 3h12v7.5H8L5 13.5v-3H2z" />,
  // Tactical optical scanner
  eye: <path d="M1.5 8 4.5 4h7l3 4-3 4h-7zM8 6 10 8l-2 2-2-2z" />,
  // The eye, struck through
  eyeOff: <path d="M1.5 8 4.5 4h5.5M14.5 8l-3 4H6M6.6 9.4 6 8l2-2M2.5 13.5l11-11" />,
  revert: <path d="M5.5 3 2.5 6l3 3M2.5 6h8.5l2.5 2.5v2L11 13H6.5" />,
  selector: <path d="M4.5 6 8 2.5 11.5 6M4.5 10 8 13.5 11.5 10" />,
  // Hexagonal gear nut
  settings: <path d="M8 1.75 13.25 4.75v6.5L8 14.25 2.75 11.25v-6.5zM8 5.75 10 7v2l-2 1.25L6 9V7z" />,
  sliders: <path d="M2 4.5h6M11 4.5h3M2 11.5h3M8 11.5h6M8 3h3v3H8zM5 10h3v3H5z" />,
  grid: <path d="M2 2h5v5H2zM9 2h5v5H9zM2 9h5v5H2zM9 9h5v5H9z" />,
  file: <path d="M3.5 1.5h6l3 3v10h-9zM9.5 1.5v3h3" />,
  panel: <path d="M2 2.5h12v11H2zM10 2.5v11" />,
  bell: <path d="M4 11V6.5L6 3.5h4l2 3V11l1.5 1.5h-11zM6.5 14h3" />,
  list: <path d="M2 4h2M6 4h8M2 8h2M6 8h8M2 12h2M6 12h6" />,
  folder: <path d="M2 3.5h4.5l1.5 1.5h6v8H2z" />,
  attach: <path d="M13 6.5 7 12.5 4.5 12.5 2.5 10.5V8l6-6H11l2 2v2L7 12H6L4.5 10.5V9.5L9.5 4.5" />,
  arrowUp: <path d="M8 13.5V2.5M3.5 7 8 2.5 12.5 7" />,
  mic: <path d="M6 2h4v5.5H6zM3.5 7.5V9L6 11.5h4L12.5 9V7.5M8 11.5V14M5.5 14h5" />,
  external: <path d="M9.5 2H14v4.5M14 2 7.5 8.5M12.5 9.5V14H2V3.5h4.5" />,
  // Chamfered plug with two prongs
  plug: <path d="M6 2v3.5M10 2v3.5M4 5.5h8v2.5L10 11H6L4 8zM8 11v3" />,
  edit: <path d="M2 14h3.5L13.5 6 10 2.5 2 10.5zM8.5 4 12 7.5" />,
  image: <path d="M1.5 2.5h13v11h-13zM4.5 5.5h1.5v1.5H4.5zM1.5 11.5 5.5 8l3 2.5 2-1.5 4 3.5" />,
  video: <path d="M1.5 3.5h9.5v9H1.5zM11 6.5 14.5 4.5v7L11 9.5" />,
  pause: <path d="M4.5 3h2.5v10H4.5zM9 3h2.5v10H9z" />,
  playSolid: <path d="M4.5 3v10l8.5-5z" fill="currentColor" />,
  sound: <path d="M2 6h3l3.5-3v10L5 10H2zM11 5.5l1.5 1.5v2L11 10.5M13 3.5l1.5 2v5L13 12.5" />,
  audio: <path d="M2 6.5v3M5 4.5v7M8 2v12M11 4.5v7M14 6.5v3" />,
  muted: <path d="M2 6h3l3.5-3v10L5 10H2zM11 6l3.5 4M14.5 6 11 10" />,
  loop: <path d="M2.5 7.5V4h10.5M10.5 2 13 4l-2.5 2M13.5 8.5V12H3M5.5 14 3 12l2.5-2" />,
  pip: (
    <>
      <path d="M1.5 2.5h13v11h-13z" />
      <path d="M8 8h4.5v3.5H8z" fill="currentColor" />
    </>
  ),
  fullscreen: <path d="M2 6V2h4M10 2h4v4M14 10v4h-4M6 14H2v-4" />,
  minus: <path d="M3 8h10" />,
  keyboard: <path d="M1.5 3.5h13v9h-13zM4 6.5h1M7 6.5h1M10 6.5h1M12.5 6.5h.5M4.5 9.5h7" />,
  // Mitered arrow pointer, as computer use's chip shows it
  pointer: <path d="M3.5 2v11l3-3 2 4.5 2-1-2-4.5h4z" />,
  repos: <path d="M2.5 6h8v7.5h-8zM5.5 6V2.5h8V10h-3" />,
} satisfies Record<IconName, ReactNode>
