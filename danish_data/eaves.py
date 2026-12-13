#!/usr/bin/env python3
"""How tall each building stands: its eaves and the rise of its roof.

A GeoDanmark building is drawn at the edge of its roof, and its corners carry the height
they were surveyed at: the eaves. The Danish height model gives the ground under the
building and the roof above the eaves. Together they say how tall the walls are, how far
the roof rises over them, and whether it is flat.

Without this the generator counts storeys: three or four blocks each and two more for the
ground floor, with a roof of its own on top. Set beside the height model that made the
houses of Slagelse, Odense and Aarhus two to three metres too tall at the median.

A building of two heights in one outline, a row of shops with a block of flats over part
of it, has its corners at both. It is built at the height most of it has (`two_heights`):
measured as one, its walls stood at the shops' eaves under a roof that rose to the top of
the flats, ten metres of roof over three of wall.

The corners are not always the building's own eaves. A house built against a taller one
shares corners with it, and those carry the neighbour's eaves. Where the corners stand
above most of the roof the height model shows, the model decides (`tags`).

A measured building gets `arnis:eave` (its walls, in metres above the ground) and either
`roof:height` (the rise of its roof) or `roof:shape=flat`. The generator builds the walls
that tall and lays the storeys the register counts into them (`danish_buildings::storeys`).
The shape of a pitched roof stays the generator's choice.
"""
import hashlib
import math

import numpy as np
import shapely

from prepare import identity

TAG = 'arnis:eave'
# Outlines smaller than this are sheds the generator sizes as it does.
MIN_AREA_M2 = 12.0
# The roof is sampled this far inside the outline: clear of the neighbour's roof and of a
# tree leaning over the eaves.
INSET_M = 0.8
GRID_M = 0.8
MIN_CELLS = 12
# Walls outside these were not surveyed at the roof, or are not a building's.
MIN_EAVE_M = 1.8
MAX_EAVE_M = 80.0
# The top of the roof: nearly the highest the model saw, without a chimney or a mast.
TOP_PERCENTILE = 95
# A roof whose top stands less than this over its eaves is flat.
FLAT_RISE_M = 1.0
# So is one whose middle stands no higher than this over them: the top is then a lift
# housing or a penthouse on a flat roof, not a ridge.
FLAT_MIDDLE_M = 0.5
# A roof seen this far below its own eaves is not there: built after the scan, or gone.
MISSING_M = 1.0
MAX_RISE_M = 25.0
# A roof that climbs this much between its low end and three quarters up slopes.
SLOPED_M = 1.5
LOW_PERCENTILE = 5
UPPER_PERCENTILE = 75
# The low end of a sloping roof is read this far over its eaves: the roof is sampled
# INSET_M inside the outline and has climbed that much by then.
LOW_OVER_EAVE_M = 0.6
# Roofs of these are laid on a slope. Tar paper lies flat, and a block of flats with flat
# roofs at three heights climbs as much as a saddle roof does.
SLOPING_ROOFS = ('roof_tiles', 'thatch', 'slate', 'fibercement')
# Eaves read under a sloping roof hold every storey the register counts but the top one, which
# may lie in the roof, at no less than this each. A block of four storeys of shops at Nytorv,
# Slagelse, that the register calls tiled has its flat roofs at two heights, and its eaves
# were read at four metres.
MIN_STOREY_M = 2.5
# A taller block in one outline with a much lower one, too small a share of it for two
# heights: at Nytorv, Slagelse, a front of four storeys at 15 m over a hall of shops at
# 7 m, under 15 % of the outline. It stands this far over the middle of the roof,
HIGH_RISE_M = 4.0
# covers at least this much ground, and at most this share of the outline,
HIGH_MIN_AREA_M2 = 60.0
HIGH_MAX_SHARE = 0.5
# is this wide at its narrowest, and has corners of the outline at its own height round
# it: a ridge of a tall roof has none, its corners lie at the eaves.
HIGH_MIN_SIDE_M = 4.0
HIGH_MIN_CORNERS = 2
HIGH_CORNER_REACH_M = 1.5
# The high part's roof rises this much over its eaves or it is flat; from this much it holds
# a storey and is a mansard, as on the front at Nytorv, else it is a saddle roof: Ryesgade's
# fronts in Aarhus, under red tile, rise 4 m and stood under a grey mansard.
HIGH_MIN_ROOF_M = 1.5
MANSARD_MIN_ROOF_M = 5.0
HIGH_TAG = 'arnis:high_part'
# A lower block stands as a part the same way: Slagelse's town hall, 15 m, has a wing of
# 5 m onto Rådhuspladsen, under a tenth of its outline, and the wing stood 15 m tall.
# The part is a high part either way, in its tag: it stands at its own height.
# Eaves that cannot hold the storeys the register counts were read off the wrong roof: a
# street front of three storeys measured at the low back buildings of its outline, in
# Aarhus. Under a flat roof every storey takes this many metres at least. Only from this
# many storeys: a house of one or two read a little low is still a low house.
FLAT_STOREY_M = 2.4
MIN_CHECKED_STOREYS = 3
# A low part's roof is read this far inside its edge.
LOW_EDGE_M = 1.6
# A building's corners standing in two groups this far apart are two heights in one outline.
SPLIT_GAP_M = 3.0
# Each height takes at least this share of the roof, or it is a chimney, a dormer, a lift
# housing or a low porch.
MIN_PART_SHARE = 0.15


def outline(wkt):
    """A GeoDanmark outline as (its footprint, the heights of its corners); None for
    anything that is not a POLYGON Z."""
    if not isinstance(wkt, str) or not wkt.lstrip().upper().startswith('POLYGON Z'):
        return None
    try:
        shape = shapely.from_wkt(wkt)
    except shapely.errors.GEOSException:
        return None
    if shape.is_empty or not shape.has_z:
        return None
    corners = shapely.get_coordinates(shape, include_z=True)
    zs = corners[:, 2]
    zs = zs[np.isfinite(zs)]
    flat = shapely.force_2d(shape)
    if not len(zs) or not flat.is_valid or flat.area < MIN_AREA_M2:
        return None
    return flat, zs


def roof_of(roof):
    """The roof heights a measurement keeps: top, middle, low end and three quarters up."""
    return {'top': round(float(np.percentile(roof, TOP_PERCENTILE)), 1),
            'middle': round(float(np.median(roof)), 1),
            'low': round(float(np.percentile(roof, LOW_PERCENTILE)), 1),
            'upper': round(float(np.percentile(roof, UPPER_PERCENTILE)), 1)}


def two_heights(corners, roof):
    """For a building of two heights, which of the roof cells stand at the height most of it
    has, and its eaves there; None for a building of one. `corners` are the corners' heights
    over the ground, `roof` the height model inside the outline.

    The corners must stand in two groups SPLIT_GAP_M apart, and the height model must show
    both: the roof over the middle of the two takes MIN_PART_SHARE to 1 - MIN_PART_SHARE,
    and stands there at the higher eaves.

    Cut in two along where the model steps up, the parts were built only where no other
    outline overlapped them by a hair, and a third of the higher parts in Slagelse went
    missing: Rådhuspladsen's shops and flats stood as an empty lot."""
    ordered = np.sort(np.asarray(corners, dtype=float))
    if len(ordered) < 4:
        return None
    k = int(np.argmax(np.diff(ordered)))
    if ordered[k + 1] - ordered[k] < SPLIT_GAP_M:
        return None
    low, high = float(np.median(ordered[:k + 1])), float(np.median(ordered[k + 1:]))
    upper = roof > (low + high) / 2
    if not MIN_PART_SHARE <= upper.mean() <= 1 - MIN_PART_SHARE:
        return None
    # The higher cells stand at the higher eaves or over them; a ridge between low eaves
    # under a taller neighbour's corners only rises towards them.
    if float(np.median(roof[upper])) < high - 1.0:
        return None
    return (upper, high, low) if upper.mean() >= 0.5 else (~upper, low, high)


def part_shape(shape, xs, ys, mask):
    """The ground a set of roof cells (`mask`) covers, as one polygon out to the roof's edge,
    or None where it is crumbs, too small or too narrow, or most of the outline."""
    if mask.sum() * GRID_M * GRID_M < HIGH_MIN_AREA_M2:
        return None
    half = GRID_M / 2
    squares = shapely.box(xs[mask] - half, ys[mask] - half, xs[mask] + half, ys[mask] + half)
    # One cell's gap closed, crumbs left.
    cells = shapely.union_all(squares).buffer(GRID_M, join_style='mitre').buffer(-GRID_M, join_style='mitre')
    pieces = [g for g in getattr(cells, 'geoms', [cells]) if g.area >= HIGH_MIN_AREA_M2]
    if not pieces:
        return None
    # Out to the edge of the roof, which the cells keep INSET_M from; where the roof steps
    # up inside, the cells' own edge is the part's.
    piece = max(pieces, key=lambda g: g.area)
    edge = shape.difference(shape.buffer(-(INSET_M + half), join_style='mitre'))
    part = piece.union(piece.buffer(INSET_M + half, join_style='mitre').intersection(edge)).intersection(shape)
    part = max(getattr(part, 'geoms', [part]), key=lambda g: g.area)
    if part.geom_type != 'Polygon' or part.area > HIGH_MAX_SHARE * shape.area:
        return None
    box = part.minimum_rotated_rectangle
    edges = list(zip(box.exterior.coords[:-1], box.exterior.coords[1:]))
    if min(math.dist(a, b) for a, b in edges[:2]) < HIGH_MIN_SIDE_M:
        return None
    return part


def part_record(part, xs, ys, roof, mask, eave, higher):
    """A part as measure() keeps it: its ring (UTM), its eaves and the top of its roof over the
    ground, whether it stands over the rest, and which roof cells are its."""
    mine = shapely.contains_xy(part, xs, ys)
    over = roof[mine & mask] if (mine & mask).any() else roof[mine]
    # A low part's top is read away from its edge: along the step the model climbs the
    # tall wall beside it, and the town hall's wing of 5 m read a roof to 12.
    if not higher:
        core = shapely.contains_xy(part.buffer(-LOW_EDGE_M, join_style='mitre'), xs, ys) & mask
        if core.sum() >= MIN_CELLS:
            over = roof[core]
    ring = part.simplify(0.3).exterior.coords[:-1]
    return {'ring': [[round(x, 2), round(y, 2)] for x, y in ring],
            'eave': round(float(eave), 1),
            'top': round(float(np.percentile(over, TOP_PERCENTILE)), 1),
            'higher': bool(higher),
            'cells': mine}


def high_part(shape, xs, ys, roof, corners):
    """A block standing far over or under the rest of its building, too small a share for two
    heights, or None: see `part_record`. `xs`, `ys` and `roof` are the cells the height model
    saw inside the outline, `corners` the outline's corners as (x, y, height over the ground).
    The block needs corners of the outline at its own height round it: a ridge of a tall roof
    has none, its corners lie at the eaves, and nor has a courtyard."""
    main = float(np.median(roof))
    for higher in (True, False):
        mask = roof > main + HIGH_RISE_M if higher else roof < main - HIGH_RISE_M
        part = part_shape(shape, xs, ys, mask)
        if part is None:
            continue
        reach = part.buffer(HIGH_CORNER_REACH_M)
        if higher:
            own = [z for x, y, z in corners if z >= main + HIGH_RISE_M - 1.0 and shapely.contains_xy(reach, x, y)]
        else:
            # A low block's corners stand at its own roof, not at the tall eaves beside it.
            low_top = float(np.percentile(roof[mask], TOP_PERCENTILE))
            own = [z for x, y, z in corners
                   if MIN_EAVE_M <= z <= low_top + 1.0 and shapely.contains_xy(reach, x, y)]
        if len(own) < HIGH_MIN_CORNERS:
            continue
        return part_record(part, xs, ys, roof, mask, float(np.median(own)), higher)
    return None


def measure(geodanmark_rows, heights, towers=()):
    """For each building, by its GeoDanmark id: its eaves and the top of its roof, in metres
    above the ground under it, and the middle of its roof. `towers` are the footprints of
    church towers, which do not count as their church's roof."""
    tall = shapely.union_all(list(towers)) if len(towers) else None
    measured = {}
    for row in geodanmark_rows:
        wkt = row.get('geometri')
        read = outline(wkt.get('wkt') if isinstance(wkt, dict) else wkt)
        if read is None:
            continue
        shape, zs = read
        inner = shape.buffer(-INSET_M)
        if inner.is_empty or inner.area < 0.3 * shape.area:
            inner = shape
        if tall is not None and inner.intersects(tall):
            inner = inner.difference(tall.buffer(INSET_M))
            if inner.is_empty:
                continue
        x0, y0, x1, y1 = inner.bounds
        gx, gy = np.meshgrid(np.arange(x0 + GRID_M / 2, x1, GRID_M), np.arange(y0 + GRID_M / 2, y1, GRID_M))
        inside = shapely.contains_xy(inner, gx, gy)
        if inside.sum() < MIN_CELLS:
            continue
        ground = heights.sample_terrain(gx[inside], gy[inside])
        roof = heights.sample(gx[inside], gy[inside])
        seen = np.isfinite(roof)
        ground = ground[np.isfinite(ground)]
        if len(ground) < MIN_CELLS or seen.sum() < MIN_CELLS:
            continue
        # The corners of a church with a tower stand at two heights; the lower is the nave's.
        base = float(np.median(ground))
        eave = float(np.median(zs)) - base
        roof = roof[seen]
        alone = tall is None or not inner.intersects(tall)
        level = two_heights(zs - base, roof) if alone else None
        xs, ys = gx[inside][seen], gy[inside][seen]
        part = None
        host_flat = False
        if level is not None:
            # The height most of it has; the other, where it makes a block, a part of its own.
            cells, eave, other = level
            shape_of = part_shape(shape, xs, ys, ~cells)
            if shape_of is not None:
                part = part_record(shape_of, xs, ys, roof, ~cells, other, other > eave)
            roof = roof[cells]
        elif alone:
            # Arnis-DK: a block too small for two heights, far over or under the rest, stands
            # as a part of its own, and the rest is measured without it.
            text = wkt.get('wkt') if isinstance(wkt, dict) else wkt
            ring_z = [(x, y, z - base) for x, y, z in shapely.get_coordinates(shapely.from_wkt(text), include_z=True)
                      if np.isfinite(z)]
            part = high_part(shape, xs, ys, roof, ring_z) if ring_z else None
            if part is not None:
                rest = ~part['cells']
                reach = shapely.Polygon(part['ring']).buffer(HIGH_CORNER_REACH_M)
                rest_corners = [z for x, y, z in ring_z if not shapely.contains_xy(reach, x, y)]
                if rest.sum() >= MIN_CELLS and rest_corners:
                    roof = roof[rest]
                    eave = float(np.median(rest_corners))
                    # Under a high block the rest is the low roofs round it.
                    host_flat = part['higher']
                else:
                    part = None
        measured[identity(row['id_lokalId'])] = {'eave': round(eave, 1), **roof_of(roof)}
        if level is not None:
            measured[identity(row['id_lokalId'])]['two_heights'] = True
        if part is not None:
            measured[identity(row['id_lokalId'])]['high_part'] = {
                **{key: part[key] for key in ('ring', 'eave', 'top', 'higher')}, 'host_flat': host_flat}
    return measured


def holds_storeys(eave, levels):
    """Whether walls `eave` metres tall hold the storeys the register counts (`levels`, its
    text), all but the top one, which may lie in the roof. Without a count, they do."""
    try:
        count = float(levels)
    except (TypeError, ValueError):
        return True
    return eave >= (count - 1) * MIN_STOREY_M


def own_eave(measure_of, roof_material=None, levels=None):
    """The eaves of a measured building: its corners', unless the roof says they are not its own.

    - A sloping roof, of a material laid on a slope, with its corners above half of it: the
      corners are a taller neighbour's. The eaves lie just under the roof's low end. In
      Slagelse a low house of 1887 with a tall tiled roof was built as a flat box of seven
      metres. Not where so low an eave cannot hold the storeys the register counts
      (`levels`): that roof is flat roofs at two heights, and the register's covering wrong.
    - A flat roof a metre and more under its corners: a garage or a shed against a taller
      house. The roof itself is the height.
    """
    eave, top, middle = measure_of['eave'], measure_of['top'], measure_of['middle']
    low, upper = measure_of.get('low'), measure_of.get('upper')
    if low is None or upper is None:
        return eave
    if upper - low >= SLOPED_M:
        under = round(low - LOW_OVER_EAVE_M, 1)
        if (eave > middle and roof_material in SLOPING_ROOFS and under >= MIN_EAVE_M
                and holds_storeys(under, levels)):
            return under
    elif top < eave - MISSING_M and middle >= MIN_EAVE_M:
        return middle
    return eave


# On a saddle roof three quarters of the ground lies under three quarters of the rise, on a
# hipped one under half of it. A top this many times as far over the eaves, and this far over
# them all, is no ridge.
STRAY_TOP = 2.2
STRAY_TOP_M = 3.0
RIDGE_OVER_UPPER = 1.4


def rise_of(measure_of, eave):
    """How far the roof rises over its eaves. A sliver of a taller neighbour inside the outline,
    or a tree over it, is the top the laser saw and not the ridge: Danmarksgade 21A in
    Fredericia has its roof at 8 m, against a house of 18 m, and got a spire of 12 m."""
    top, upper = measure_of['top'], measure_of.get('upper')
    rise = top - eave
    if upper is not None and top - upper > STRAY_TOP_M and rise > STRAY_TOP * max(upper - eave, 0):
        return max(upper - eave, 0) * RIDGE_OVER_UPPER
    return rise


# Coverings only laid on a slope. Fibre cement and slate-like sheets lie on low ones too.
TILED = ('roof_tiles', 'thatch', 'slate')
MODERN_FROM = '1990'


def tiled_slope(measure_of, roof_material, levels, built):
    """Whether a roof whose middle lies no higher than its corners is a slope all the same: the
    register calls it tiled and the model shows it climbing. A house with wings has its corners
    at several eaves. Slagelse Bibliotek, under red tile from 8 m to 12, stood flat and grey; on
    the aerial photos 10 of 12 such buildings have a pitched roof. Not a block of three storeys
    or more from 1990 on, whose "tile" may be brick laid flat (Howitzvej 32, Frederiksberg)."""
    low, upper = measure_of.get('low'), measure_of.get('upper')
    if (roof_material not in TILED or low is None or upper is None or upper - low < SLOPED_M
            or measure_of['middle'] < measure_of['eave']):
        return False
    try:
        tall = float(levels) >= MIN_CHECKED_STOREYS
    except (TypeError, ValueError):
        tall = False
    return not (tall and str(built or '')[:4] >= MODERN_FROM)


def tags(measure_of, roof_material=None, levels=None, built=None):
    """The tags of a measured building; {} where the measurement says nothing."""
    eave = own_eave(measure_of, roof_material, levels)
    top, middle = measure_of['top'], measure_of['middle']
    if not MIN_EAVE_M <= eave <= MAX_EAVE_M or top < eave - MISSING_M:
        return roof_itself(measure_of, roof_material, levels)
    part = measure_of.get('high_part') or {}
    # A building with a high part is the low roofs round it: flat, at the height most of
    # them stand at. At Nytorv the hall's roofs stand at several heights, which read as a
    # slope, and the register's tile, the front's, laid it in tile.
    if part.get('host_flat', 'higher' not in part and bool(part)):
        return {TAG: f'{max(eave, middle):.1f}', 'roof:shape': 'flat'}
    rise = rise_of(measure_of, eave)
    out = {TAG: f'{eave:.1f}'}
    if rise < FLAT_RISE_M or (middle - eave < FLAT_MIDDLE_M
                              and not tiled_slope(measure_of, roof_material, levels, built)):
        out['roof:shape'] = 'flat'
    elif rise <= MAX_RISE_M:
        out['roof:height'] = f'{rise:.1f}'
    # Eaves that cannot hold the storeys the register counts were read off the wrong roof,
    # and the building stands at its storeys instead. Not one with a higher part: the
    # register's storeys are the part's.
    try:
        count = float(levels)
    except (TypeError, ValueError):
        count = None
    if count and count >= MIN_CHECKED_STOREYS and not part.get('higher'):
        need = count * FLAT_STOREY_M if out.get('roof:shape') == 'flat' else (count - 1) * MIN_STOREY_M
        if eave < need:
            # Built since the laser flew over: it saw what stood there before.
            new = str(built or '')[:4] >= SCANNED_FROM and measure_of['top'] < need
            # A street front that holds the storeys, with more low back buildings than front:
            # Ryesgade 6 and 10 in Aarhus.
            walls = count * FLAT_STOREY_M
            front = measure_of['middle'] < walls <= measure_of.get('upper', measure_of['top'])
            return {} if new or front else roof_itself(measure_of, roof_material, levels)
    return out


# The first flights of the national height model are from this year.
SCANNED_FROM = '2014'
# What stands this far over a base of less than half its height is a tower.
TOWER_M = 30.0
# A roof whose low end lies this far under three quarters of it is steep, not flat, unless its
# covering is one laid flat.
STEEP_M = 5.0
ROOFING_FELT = ('tar_paper', 'built_up')
FLAT_COVERINGS = (*ROOFING_FELT, 'metal')


def roof_itself(measure_of, roof_material=None, levels=None):
    """The tags of a building whose corners say nothing of its height, read off its roof: what
    the laser saw is nearer the truth than the register's storeys. Between an even slope's
    eaves and its ridge its middle lies halfway. Where most of the roof stands far under its
    top, the building is as low as most of it: Bredgade 1 in Thyborøn, 3.3 m with a corner of
    11 m and four storeys in the register, stood 29 m tall. A tower on a low base is left to
    its storeys: Bohrsgade 2 in Copenhagen is 100 m over a base of 33 m."""
    top, middle = measure_of['top'], measure_of['middle']
    if middle < MIN_EAVE_M or (top >= TOWER_M and middle < top / 2):
        return {}
    eave = 2 * middle - top
    if top - eave < FLAT_RISE_M or eave < max(MIN_EAVE_M, middle / 2):
        # Sankt Mortens Kirke in Randers: a steep roof from 10 m to 28 over a nave and its
        # aisles, whose middle says nothing of where it starts.
        low, upper = measure_of.get('low'), measure_of.get('upper')
        if low is not None and upper - low >= STEEP_M and roof_material not in FLAT_COVERINGS:
            # Over walls at least half as tall as it, or it is a shed under a neighbour or a tree.
            # Hipped: the outline of such a building is a nave with its porch and chancel, and a
            # saddle roof as steep as that over it came out in spikes.
            under = round(low - LOW_OVER_EAVE_M, 1)
            rise = rise_of(measure_of, under)
            if under >= max(MIN_EAVE_M, rise / 2) and holds_storeys(under, levels):
                return {TAG: f'{under:.1f}', 'roof:shape': 'hipped', 'roof:height': f'{rise:.1f}'}
        return {TAG: f'{middle:.1f}', 'roof:shape': 'flat'}
    return {TAG: f'{eave:.1f}', 'roof:height': f'{top - eave:.1f}'}


# On a building with a high part: its own eaves and the rise from there to the top of the part,
# for a church, whose nave and aisles lie under one roof. Only OpenStreetMap knows a church.
WHOLE_TAG = 'arnis:whole_roof'


def high_part_tags(building, geodanmark_id, part, roof_material=None):
    """The tags of a building's high part, or None when its heights make none: what the
    building is, which building it stands in, and how tall it and its roof stand. A high
    part's roof that holds a storey is a mansard, as on the town blocks round a square, any
    other a saddle roof; its covering is left to the generator, as the register's is the
    whole building's. A flat one keeps the register's where that is laid flat."""
    eave, top = part['eave'], part['top']
    if not MIN_EAVE_M <= eave <= MAX_EAVE_M or top < eave - MISSING_M:
        return None
    out = {'building:part': building or 'yes', HIGH_TAG: geodanmark_id}
    roof = top - eave
    # Under a covering laid flat it is the plant on the roof that stands over the eaves: the wing
    # of three storeys at Zealand, Slagelse, has vents of 2.4 m and got a tiled saddle roof.
    # Not sheet metal, which the nave of Sankt Mikkels Kirke has on a slope.
    low = roof_material in ROOFING_FELT and roof < MANSARD_MIN_ROOF_M
    if HIGH_MIN_ROOF_M <= roof <= MAX_RISE_M and not low:
        out['roof:shape'] = 'mansard' if part.get('higher', True) and roof >= MANSARD_MIN_ROOF_M else 'gabled'
        out['roof:height'] = f'{roof:.1f}'
        out['height'] = f'{top:.1f}'
    else:
        out['roof:shape'] = 'flat'
        out['height'] = f'{eave:.1f}'
        if roof_material in ROOFING_FELT:
            out['roof:material'] = roof_material
    return out


def append_high_parts(supplement, parts):
    """Adds each (tags, ring in UTM) as a building part way. Returns how many."""
    if not parts:
        return 0
    from pyproj import Transformer
    to_ll = Transformer.from_crs(25832, 4326, always_xy=True)
    ids = {e['id'] for e in supplement['elements']}

    def osm_id(key):
        value = (1 << 60) | (int.from_bytes(hashlib.sha256(('high:' + key).encode()).digest()[:8], 'big')
                             & ((1 << 60) - 1))
        if value in ids:
            raise ValueError('Synthetic ID collision')
        ids.add(value)
        return value

    for part_tags, ring in parts:
        key = part_tags[HIGH_TAG]
        nodes = []
        for index, (x, y) in enumerate(ring):
            lon, lat = to_ll.transform(x, y)
            node = osm_id(f'{key}/node/{index}')
            nodes.append(node)
            supplement['elements'].append({'type': 'node', 'id': node, 'lon': lon, 'lat': lat})
        nodes.append(nodes[0])
        supplement['elements'].append({'type': 'way', 'id': osm_id(key), 'nodes': nodes, 'tags': part_tags})
    supplement['arnis_dk'].setdefault('counts', {})['high_parts'] = len(parts)
    return len(parts)


def apply(supplement, measured):
    """Tags the supplement's buildings with what was measured of them, and adds the high
    parts measured in them. Returns how many buildings were tagged."""
    tagged = two = 0
    parts = []
    for element in supplement['elements']:
        own = element.get('tags') or {}
        measure_of = measured.get(own.get('arnis:geodanmark_id'))
        if measure_of is None or 'building' not in own:
            continue
        new = tags(measure_of, own.get('roof:material'), own.get('building:levels'),
                   own.get('start_date'))
        # A mapped height or roof stays as it is mapped.
        if not new or any(key in own for key in ('height', 'roof:height', 'roof:shape')):
            continue
        own.update(new)
        tagged += 1
        two += bool(measure_of.get('two_heights'))
        high = measure_of.get('high_part')
        part_tags = high and high_part_tags(own.get('building'), own['arnis:geodanmark_id'], high,
                                            own.get('roof:material'))
        if part_tags:
            parts.append((part_tags, high['ring']))
            whole = own_eave(measure_of, own.get('roof:material'), own.get('building:levels'))
            if high.get('higher') and MIN_EAVE_M <= whole < high['top']:
                own[WHOLE_TAG] = f"{whole:.1f}+{high['top'] - whole:.1f}@{own['arnis:geodanmark_id']}"
    if tagged:
        supplement['arnis_dk'].setdefault('counts', {})['measured_heights'] = tagged
    if two:
        supplement['arnis_dk']['counts']['two_heights'] = two
    append_high_parts(supplement, parts)
    return tagged


def add(supplement, geodanmark_rows, heights, towers=()):
    """Measures the buildings among `geodanmark_rows` and tags them in the supplement."""
    if heights is None:
        return 0
    return apply(supplement, measure(geodanmark_rows, heights, towers))
