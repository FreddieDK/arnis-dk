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
    return (upper, high) if upper.mean() >= 0.5 else (~upper, low)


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
        level = two_heights(zs - base, roof) if tall is None or not inner.intersects(tall) else None
        if level is not None:
            cells, eave = level
            roof = roof[cells]
        measured[identity(row['id_lokalId'])] = {'eave': round(eave, 1), **roof_of(roof)}
        if level is not None:
            measured[identity(row['id_lokalId'])]['two_heights'] = True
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


def tags(measure_of, roof_material=None, levels=None):
    """The tags of a measured building; {} where the measurement says nothing."""
    eave = own_eave(measure_of, roof_material, levels)
    top, middle = measure_of['top'], measure_of['middle']
    if not MIN_EAVE_M <= eave <= MAX_EAVE_M or top < eave - MISSING_M:
        return {}
    rise = top - eave
    out = {TAG: f'{eave:.1f}'}
    if rise < FLAT_RISE_M or middle - eave < FLAT_MIDDLE_M:
        out['roof:shape'] = 'flat'
    elif rise <= MAX_RISE_M:
        out['roof:height'] = f'{rise:.1f}'
    return out


def apply(supplement, measured):
    """Tags the supplement's buildings with what was measured of them. Returns how many."""
    tagged = two = 0
    for element in supplement['elements']:
        own = element.get('tags') or {}
        measure_of = measured.get(own.get('arnis:geodanmark_id'))
        if measure_of is None or 'building' not in own:
            continue
        new = tags(measure_of, own.get('roof:material'), own.get('building:levels'))
        # A mapped height or roof stays as it is mapped.
        if not new or any(key in own for key in ('height', 'roof:height', 'roof:shape')):
            continue
        own.update(new)
        tagged += 1
        two += bool(measure_of.get('two_heights'))
    if tagged:
        supplement['arnis_dk'].setdefault('counts', {})['measured_heights'] = tagged
    if two:
        supplement['arnis_dk']['counts']['two_heights'] = two
    return tagged


def add(supplement, geodanmark_rows, heights, towers=()):
    """Measures the buildings among `geodanmark_rows` and tags them in the supplement."""
    if heights is None:
        return 0
    return apply(supplement, measure(geodanmark_rows, heights, towers))
