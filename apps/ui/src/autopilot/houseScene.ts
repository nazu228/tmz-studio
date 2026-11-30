/**
 * Isometric house preview, ported from the legacy `district_geometry.py` /
 * `static/js/autopilot.js` (`districtSeed`, `districtBuildingMetrics`,
 * `districtPrism`). The same seed always draws the same building, so the
 * console keeps the visual identity of the old Sara panel.
 */

const SEED_INIT = 2166136261
const SEED_PRIME = 16777619

export function districtSeed(name: string): number {
  let hash = SEED_INIT
  for (const char of String(name || '')) {
    hash = Math.imul(hash ^ char.charCodeAt(0), SEED_PRIME)
  }
  return hash >>> 0
}

function metrics(seed: number) {
  const variant = seed % 3
  const height = [78, 61, 68][variant] + ((seed >>> 3) % 2) * 7
  const half = [29, 34, 31][variant] + ((seed >>> 5) % 3)
  return { variant, height, half, depth: half / 2, floors: Math.floor(height / 14) }
}

function prism(seed: number, selected: boolean): string {
  const { variant, height: h, half: w, depth: d, floors } = metrics(seed)
  const windows: string[][] = [[], []]
  const sills: string[] = []
  const seams: string[] = []
  for (let floor = 0; floor < floors; floor++) {
    const level = -h + 19 + floor * 14
    if (level < 0) seams.push(`M${-w},${level} L0,${level + d} L${w},${level}`)
    for (let side = 0; side < 2; side++) {
      for (let col = 0; col < 3; col++) {
        const x = side === 0 ? -w + 4 + (col * (w - 7)) / 3 : 4 + (col * (w - 7)) / 3
        const y = -h + 10 + floor * 14 + (side === 0 ? (x + w) / 2 : d - x / 2)
        const slope = side === 0 ? 2.5 : -2.5
        const lit = ((seed >>> 4) + floor * 7 + col * 11 + side * 3) % 9 < 2 ? 1 : 0
        windows[lit].push(`M${x},${y} l5,${slope} v6 l-5,${-slope} z`)
        sills.push(`M${x - 0.5},${y + 6.5} l6,${side === 0 ? 3 : -3}`)
      }
    }
  }
  const roofUnit = (x: number, y: number, size = 1) =>
    `<g transform="translate(${x} ${y}) scale(${size})"><path class="iso-equipment-front" d="M-7 -5 L3 0 V6 L-7 1 Z"/><path class="iso-equipment-side" d="M3 0 L9 -3 V3 L3 6 Z"/><path class="iso-equipment-top" d="M-7 -5 L-1 -8 L9 -3 L3 0 Z"/><path class="iso-vent-grille" d="M-5 -1 l6 3 M-5 1 l6 3"/></g>`
  const equipment = variant === 1 ? roofUnit(-8, -h - 3, 0.7) + roofUnit(8, -h + 3, 0.6) : roofUnit(3, -h - 3, 0.9)
  const aerial = variant === 0 ? `<path class="iso-aerial" d="M${-w / 3} ${-h - d / 3} v-13 m-4 5 h8 m-6 -4 h4"/>` : ''
  const colors = [
    ['#354255', '#233045', '#56657b'],
    ['#3b4755', '#293544', '#687286'],
    ['#454552', '#2d3040', '#606478'],
  ][variant]
  const edge = `M${-w} 0 V${-h} L0 ${-h - d} L${w} ${-h} V0 L0 ${d} Z`
  const doorwayX = -w * 0.48
  const doorwayY = (doorwayX + w) / 2
  const balconies =
    variant === 2
      ? `<path class="iso-balcony" d="M${-w + 3} ${-h + 35} l${w - 6} ${(w - 6) / 2} v4 l${-w + 6} ${(-w + 6) / 2} z M${-w + 3} ${-h + 49} l${w - 6} ${(w - 6) / 2} v4 l${-w + 6} ${(-w + 6) / 2} z"/>`
      : ''
  const body = `<g class="iso-building variant-${variant}" style="--house-left:${colors[0]};--house-right:${colors[1]};--house-roof:${colors[2]}">
    <path class="iso-shadow" d="M${-w - 8} 3 L8 ${-d - 4} L${w + 23} 9 L12 ${d + 16} Z"/>
    <polygon class="iso-base" points="0,${-d - 7} ${w + 11},0 0,${d + 10} ${-w - 11},0"/>
    <path class="iso-left" d="M${-w} ${-h} L0 ${-h + d} V${d} L${-w} 0 Z"/>
    <path class="iso-right" d="M0 ${-h + d} L${w} ${-h} V0 L0 ${d} Z"/>
    <path class="iso-foundation" d="M${-w} -4 L0 ${d - 4} L${w} -4 V0 L0 ${d} L${-w} 0 Z"/>
    <path class="iso-stairwell" d="M${w - 8} ${-h + 4} l5 -2.5 V1 l-5 2.5 Z"/>
    <path class="iso-seams" d="${seams.join(' ')}"/>
    <path class="iso-window" d="${windows[0].join(' ')}"/><path class="iso-window lit" d="${windows[1].join(' ')}"/>
    <path class="iso-sills" d="${sills.join(' ')}"/>${balconies}
    <path class="iso-door" d="M${doorwayX} ${doorwayY - 14} l6 3 v14 l-6 -3 Z"/>
    <path class="iso-canopy" d="M${doorwayX - 3} ${doorwayY - 16} l11 5.5 l-4 2 l-11 -5.5 Z"/>
    <path class="iso-steps" d="M${doorwayX - 4} ${doorwayY + 2} l10 5 l-5 2.5 l-10 -5 M${doorwayX - 7} ${doorwayY + 5} l10 5"/>
    <path class="iso-roof" d="M0 ${-h - d} L${w} ${-h} L0 ${-h + d} L${-w} ${-h} Z"/>
    <path class="iso-roof-inset" d="M0 ${-h - d + 5} L${w - 9} ${-h} L0 ${-h + d - 5} L${-w + 9} ${-h} Z"/>
    <path class="iso-parapet" d="M${-w} ${-h} l${w} ${d} l${w} ${-d} v3 l${-w} ${d} l${-w} ${-d} Z"/>
    ${equipment}${aerial}</g>`
  return (selected ? `<path class="iso-glow-wide" d="${edge}"/>` : '') + body + (selected ? `<path class="iso-glow-edge" d="${edge}"/>` : '')
}

const cache = new Map<string, string>()

/** SVG body for a house; cached by seed + selection state. */
export function houseSvg(name: string, selected = false): string {
  const key = `${districtSeed(name)}:${selected ? 1 : 0}`
  const hit = cache.get(key)
  if (hit) return hit
  const body = `<svg viewBox="-54 -112 108 136" class="ap-house-svg" aria-hidden="true">${prism(districtSeed(name), selected)}</svg>`
  cache.set(key, body)
  if (cache.size > 128) {
    const first = cache.keys().next().value
    if (first) cache.delete(first)
  }
  return body
}
