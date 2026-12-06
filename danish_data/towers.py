#!/usr/bin/env python3
"""Church towers, from the heights GeoDanmark surveys at each corner of a roof.

A GeoDanmark building is one outline, drawn at the edge of its roof, and every corner
carries the height it was measured at. Where a church has a tower, the tower's corners
stand many metres above the rest, and together they are its footprint. OpenStreetMap has
neither the tower nor any height for these churches, so without this a church is a low
hall with no tower at all.

A tower becomes a `building:part` of its own in the supplement, a bell tower: the corners
that stand high, how tall they stand above the ground, and the roof above them. The ground
and the top of the roof come from the Danish height model, so towers need it, as untyped
hedges do. The generator gives the tower the walls of its church and lets the church's
outline step aside for it (`danish_buildings::attach_towers`).
"""
import hashlib
import math
import re

import numpy as np
import shapely
from pyproj import Transformer
from shapely.geometry import Polygon

from prepare import active, identity

TAG = 'arnis:tower'
# BBR byg021BygningensAnvendelse: a church or another building of worship.
CHURCH_USE = '414'
# A tower's corners stand at least this far above the middle corner of the outline.
MIN_RISE_M = 4.0
# Corners of one tower lie within this of each other; a gable's rise and fall do not.
LEVEL_M = 2.5
MIN_AREA_M2 = 12.0
MIN_SIDE_M = 3.0
# A tower is a part of the church, not most of it.
MAX_SHARE = 0.5
# How much of its bounding rectangle a tower fills; a sliver along a gable fills little.
MIN_FILL = 0.6
# A roof this much taller than the tower is wide is a spire.
SPIRE_RATIO = 0.8
MIN_ROOF_M = 1.5
POINT = re.compile(r'(-?\d+(?:\.\d+)?) (-?\d+(?:\.\d+)?) (-?\d+(?:\.\d+)?)')


def corners(wkt):
    """The outer ring of a POLYGON Z as (x, y, z), without its closing corner; [] for
    anything else, such as an outline without heights or one with courtyards."""
    if not isinstance(wkt, str) or not wkt.lstrip().upper().startswith('POLYGON Z') or wkt.count('(') != 2:
        return []
    points = [(float(x), float(y), float(z)) for x, y, z in POINT.findall(wkt)]
    return points[:-1] if len(points) > 3 and points[0][:2] == points[-1][:2] else []


def runs(points):
    """Runs of neighbouring corners that stand high above the outline's middle corner and
    level with each other, round the ring."""
    base = float(np.median([p[2] for p in points]))
    high = [p[2] >= base + MIN_RISE_M for p in points]
    if not any(high) or all(high):
        return base, []
    # Start at a low corner, so no run is cut in two by where the ring begins.
    start = high.index(False)
    order = points[start:] + points[:start]
    found, run = [], []
    for point in order + [order[0]]:
        if point[2] >= base + MIN_RISE_M and (not run or abs(point[2] - run[-1][2]) <= LEVEL_M):
            run.append(point)
            continue
        if len(run) >= 3:
            found.append(run)
        run = [point] if point[2] >= base + MIN_RISE_M else []
    return base, found


def find(geodanmark_rows, bbr_rows, at):
    """The towers of the churches among `geodanmark_rows`: for each its church's id, its
    footprint in UTM, and the height its corners were surveyed at (DVR90)."""
    churches = {identity(row.get('id_lokalId')) for row in bbr_rows
                if str(row.get('byg021BygningensAnvendelse')) == CHURCH_USE and active(row, '6', at)}
    towers = []
    for row in geodanmark_rows:
        if identity(row.get('BBRUUID')) not in churches:
            continue
        wkt = row.get('geometri')
        points = corners(wkt.get('wkt') if isinstance(wkt, dict) else wkt)
        if len(points) < 5:
            continue
        whole = Polygon([p[:2] for p in points])
        if not whole.is_valid or whole.area <= 0:
            continue
        _, found = runs(points)
        for index, run in enumerate(found):
            shape = Polygon([p[:2] for p in run])
            if not shape.is_valid or shape.area < MIN_AREA_M2 or shape.area > MAX_SHARE * whole.area:
                continue
            box = shape.minimum_rotated_rectangle
            edges = list(zip(box.exterior.coords[:-1], box.exterior.coords[1:]))
            sides = sorted(math.dist(a, b) for a, b in edges[:2])
            if sides[0] < MIN_SIDE_M or shape.area < MIN_FILL * box.area:
                continue
            towers.append({'key': f'{identity(row["id_lokalId"])}/{index}', 'church': identity(row['id_lokalId']),
                           'ring': [p[:2] for p in run], 'eave': float(np.mean([p[2] for p in run])),
                           'side': sides[0]})
    return towers


def measure(towers, heights):
    """For each tower, by its key: the ground it stands on (DVR90) and how far its top
    stands above that, read from the height model."""
    measured = {}
    for tower in towers:
        shape = Polygon(tower['ring'])
        x0, y0, x1, y1 = shape.bounds
        gx, gy = np.meshgrid(np.arange(x0, x1, 0.4), np.arange(y0, y1, 0.4))
        inside = shapely.contains_xy(shape, gx, gy)
        if inside.sum() < 8:
            continue
        ground = heights.sample_terrain(gx[inside], gy[inside])
        growth = heights.sample(gx[inside], gy[inside])
        if np.isnan(ground).all() or np.isnan(growth).all():
            continue
        measured[tower['key']] = {'ground': round(float(np.nanmedian(ground)), 2),
                                  'top': round(float(np.nanpercentile(growth, 98)), 2)}
    return measured


def part_tags(tower, measure_of):
    """The tags of a tower's building part, or None when its heights make no tower."""
    eave = tower['eave'] - measure_of['ground']
    if eave < MIN_RISE_M:
        return None
    roof = max(0.0, measure_of['top'] - eave)
    # A bell tower is built as one: plain walls with slits, and the belfry's openings at the top.
    tags = {'building:part': 'bell_tower', TAG: tower['church']}
    if roof >= MIN_ROOF_M:
        # A tall point is a spire; anything lower is the saddle roof most Danish towers have.
        tags['roof:shape'] = 'pyramidal' if roof >= SPIRE_RATIO * tower['side'] else 'gabled'
        tags['roof:height'] = f'{roof:.1f}'
    else:
        roof = 0.0
        tags['roof:shape'] = 'flat'
    tags['height'] = f'{eave + roof:.1f}'
    return tags


def append_elements(supplement, towers, measured):
    """Adds each measured tower to the supplement as a building part. Returns how many."""
    to_ll = Transformer.from_crs(25832, 4326, always_xy=True)
    ids = {e['id'] for e in supplement['elements']}

    def osm_id(key):
        value = (1 << 60) | (int.from_bytes(hashlib.sha256(('tower:' + key).encode()).digest()[:8], 'big')
                             & ((1 << 60) - 1))
        if value in ids:
            raise ValueError('Synthetic ID collision')
        ids.add(value)
        return value

    added = 0
    for tower in towers:
        tags = part_tags(tower, measured[tower['key']]) if tower['key'] in measured else None
        if tags is None:
            continue
        nodes = []
        for index, (x, y) in enumerate(tower['ring']):
            lon, lat = to_ll.transform(x, y)
            node = osm_id(f'{tower["key"]}/node/{index}')
            nodes.append(node)
            supplement['elements'].append({'type': 'node', 'id': node, 'lon': lon, 'lat': lat})
        nodes.append(nodes[0])
        supplement['elements'].append({'type': 'way', 'id': osm_id(tower['key']), 'nodes': nodes, 'tags': tags})
        added += 1
    if added:
        supplement['arnis_dk'].setdefault('counts', {})['church_towers'] = added
    return added


def add(supplement, geodanmark_rows, bbr_rows, at, heights):
    """Finds, measures and adds the church towers among `geodanmark_rows`."""
    towers = find(geodanmark_rows, bbr_rows, at)
    return append_elements(supplement, towers, measure(towers, heights) if heights is not None else {})
