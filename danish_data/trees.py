#!/usr/bin/env python3
"""Trees where the Danish height model shows them.

The height model gives what stands over the ground (surface minus terrain) every 0.4 m.
Outside buildings and hedges, what stands three metres and more, rough and in a patch of a
few square metres, is a tree crown: a lamp post or a wire is too thin, a lorry or a shed
the register lacks too flat. Each crown gets one trunk at its highest point, at least
SPACING_M from the next.

Without them Arnis guesses trees from a global canopy map and keeps 15 per cent of them
in towns. Set beside the height model the middle of Slagelse had a tree over 4.7 per cent
of its open ground against 9.9, and a guessed tree stood where a real one did in one place
in seven. A street tree in the pavement, on a square or between parking bays was never
there; plain Arnis, which keeps every guess, planted them on squares where none stand.

Each crown becomes a node tagged `natural=tree`, its `height` in metres and `arnis:tree`,
which the generator plants where it stands, on a pavement too but not in a carriageway,
and takes as the town's trees in place of the guessed ones.
"""
import numpy as np
import shapely

TAG = 'arnis:tree'
GRID_M = 1.0
# What stands this high over the ground outside a building can be a tree.
MIN_GROWTH_M = 3.0
# A crown's top stands at least this high, and no tree stands higher.
MIN_TOP_M = 4.0
MAX_TOP_M = 40.0
# Of the nine cells round a cell this many stand high: a lamp post, a mast or a wire does not.
DENSE = 6
# A trunk stands at the highest point within this many cells, and this far from the next.
WINDOW = 2
SPACING_M = 5.0
# A crown is uneven; the flat top of a lorry or a shed is not.
ROUGH_M = 0.3
BUILDING_MARGIN_M = 1.0
HEDGE_MARGIN_M = 1.5
CHUNK_M = 400.0


def shifted(a, dx, dy):
    """`a` moved by (dx, dy) cells, zero where it moved in from outside."""
    out = np.zeros_like(a)
    h, w = a.shape
    ys, yd = (slice(0, h - dy), slice(dy, h)) if dy >= 0 else (slice(-dy, h), slice(0, h + dy))
    xs, xd = (slice(0, w - dx), slice(dx, w)) if dx >= 0 else (slice(-dx, w), slice(0, w + dx))
    out[yd, xd] = a[ys, xs]
    return out


def window_sum(a, r):
    """The sum of `a` over the (2r + 1)² cells round each cell."""
    return sum(shifted(a, dx, dy) for dx in range(-r, r + 1) for dy in range(-r, r + 1))


def window_max(a, r):
    out = a.copy()
    for dx in range(-r, r + 1):
        for dy in range(-r, r + 1):
            out = np.maximum(out, shifted(a, dx, dy))
    return out


def find(heights, area, buildings=(), hedges=()):
    """The crowns in `area`, a polygon in UTM 32, as (x, y, height in metres): the highest
    point of each, one per SPACING_M. `buildings` and `hedges` are geometries in UTM whose
    growth is theirs, not a tree's. The area is read in squares of CHUNK_M, so a tile of
    the store does not hold nine million cells at once."""
    blocked = []
    for geoms, margin in ((buildings, BUILDING_MARGIN_M), (hedges, HEDGE_MARGIN_M)):
        blocked += [g.buffer(margin) for g in geoms if g is not None and not g.is_empty]
    blocked = shapely.union_all(blocked) if blocked else None
    if blocked is not None:
        shapely.prepare(blocked)
    shapely.prepare(area)
    x0, y0, x1, y1 = area.bounds
    margin = (WINDOW + 2) * GRID_M
    peaks = []
    for cx in np.arange(x0, x1, CHUNK_M):
        for cy in np.arange(y0, y1, CHUNK_M):
            peaks += chunk_peaks(heights, area, blocked, (cx, cy, min(cx + CHUNK_M, x1), min(cy + CHUNK_M, y1)), margin)
    peaks.sort(key=lambda p: -p[2])
    taken, crowns = {}, []
    for x, y, h in peaks:
        cell = (int(x // SPACING_M), int(y // SPACING_M))
        near = [taken.get((cell[0] + dx, cell[1] + dy), []) for dx in (-1, 0, 1) for dy in (-1, 0, 1)]
        if any((x - ox) ** 2 + (y - oy) ** 2 < SPACING_M ** 2 for group in near for ox, oy in group):
            continue
        taken.setdefault(cell, []).append((x, y))
        crowns.append((round(x, 1), round(y, 1), round(h, 1)))
    return crowns


def chunk_peaks(heights, area, blocked, bounds, margin):
    """The crown tops in one square of `find`, read with `margin` round it so a crown on its
    edge is seen whole; only the tops inside the square are kept."""
    x0, y0, x1, y1 = bounds
    gx, gy = np.meshgrid(np.arange(x0 - margin + GRID_M / 2, x1 + margin, GRID_M),
                         np.arange(y0 - margin + GRID_M / 2, y1 + margin, GRID_M))
    growth = np.nan_to_num(heights.sample(gx.ravel(), gy.ravel()).reshape(gx.shape), nan=0.0).astype(np.float64)
    high = growth >= MIN_GROWTH_M
    if not high.any():
        return []
    rows, cols = np.nonzero(high)
    keep = shapely.contains_xy(area, gx[rows, cols], gy[rows, cols])
    if blocked is not None:
        keep &= ~shapely.contains_xy(blocked, gx[rows, cols], gy[rows, cols])
    high[rows[~keep], cols[~keep]] = False
    high &= window_sum(high.astype(np.int32), 1) >= DENSE
    if not high.any():
        return []
    g = np.where(high, growth, 0.0)
    n = window_sum(high.astype(np.float64), WINDOW)
    s1, s2 = window_sum(g, WINDOW), window_sum(g * g, WINDOW)
    with np.errstate(invalid='ignore', divide='ignore'):
        rough = np.nan_to_num(np.sqrt(np.maximum(s2 / n - (s1 / n) ** 2, 0.0)))
    smooth = window_sum(g, 1) / 9.0
    top = high & (smooth >= window_max(smooth, WINDOW) - 1e-9) & (growth >= MIN_TOP_M) & (growth <= MAX_TOP_M)
    top &= rough >= ROUGH_M
    top &= (gx >= x0) & (gx < x1) & (gy >= y0) & (gy < y1)
    rows, cols = np.nonzero(top)
    return [(float(gx[r, c]), float(gy[r, c]), float(growth[r, c])) for r, c in zip(rows, cols)]


def append_elements(supplement, crowns, to_latlon):
    """Adds each crown to the supplement as a tree node. Returns how many."""
    elements = supplement['elements']
    next_id = max((e['id'] for e in elements if isinstance(e.get('id'), int)), default=0) + 1
    if not crowns:
        return 0
    lons, lats = to_latlon.transform([c[0] for c in crowns], [c[1] for c in crowns])
    for k, ((_, _, h), lat, lon) in enumerate(zip(crowns, lats, lons)):
        elements.append({'type': 'node', 'id': next_id + k, 'lat': round(float(lat), 7), 'lon': round(float(lon), 7),
                         'tags': {'natural': 'tree', 'height': f'{h:.0f}', TAG: 'height_model'}})
    supplement.setdefault('arnis_dk', {}).setdefault('counts', {})['trees'] = len(crowns)
    return len(crowns)


def add(supplement, heights, bbox):
    """Finds the crowns in `bbox` (south, west, north, east) and adds them to the supplement,
    keeping clear of its buildings and hedges. Returns how many; none without a height model."""
    if heights is None:
        return 0
    from pyproj import Transformer
    to_utm = Transformer.from_crs(4326, 25832, always_xy=True)
    to_latlon = Transformer.from_crs(25832, 4326, always_xy=True)
    south, west, north, east = bbox
    area = shapely.box(*to_utm.transform_bounds(west, south, east, north, densify_pts=21))
    nodes = {e['id']: (e['lon'], e['lat']) for e in supplement['elements'] if e.get('type') == 'node'}
    buildings, hedges = [], []
    for e in supplement['elements']:
        tags = e.get('tags') or {}
        if e.get('type') != 'way' or not ('building' in tags or 'arnis:hedge' in tags):
            continue
        pts = [nodes[n] for n in e.get('nodes', []) if n in nodes]
        if len(pts) < 2:
            continue
        xs, ys = to_utm.transform([p[0] for p in pts], [p[1] for p in pts])
        coords = list(zip(xs, ys))
        if 'building' in tags and len(coords) >= 4:
            shape = shapely.Polygon(coords)
            buildings.append(shape if shape.is_valid else shape.buffer(0))
        elif 'arnis:hedge' in tags:
            hedges.append(shapely.LineString(coords))
    return append_elements(supplement, find(heights, area, buildings, hedges), to_latlon)
