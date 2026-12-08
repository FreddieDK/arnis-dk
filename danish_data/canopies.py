#!/usr/bin/env python3
"""Narrow buildings without a register record that lean on a house: canopies, not houses.

GeoDanmark draws everything with a roof as a building: also the awning over a café's
tables, the lean-to over the bicycles and the porch roof over a back door. The register
(BBR) knows none of them. Built as a house, a strip two metres wide became a wall with
windows in front of the café's own wall, its windows and its name plate.

A building is a canopy when
- the register has no record of it,
- it is narrower than `NARROW_M`, too narrow to hold a room in blocks, and
- it stands against a building the register does know.

It is tagged `building=roof`, which the generator builds as a roof on posts, with the
height measured at its edge where there is one.
"""
import math

from shapely.geometry import Polygon
from shapely.strtree import STRtree

NARROW_M = 3.0
# Outlines surveyed at the roof edge of two neighbours seldom share a line exactly.
TOUCH_M = 0.3
# What the generator builds a canopy as tall as, at the least.
HEIGHT_M = 3.0
MEASURED = ('arnis:eave', 'roof:height', 'roof:shape')


def width(shape):
    """The short side of the smallest rectangle round an outline, in metres."""
    corners = list(shape.minimum_rotated_rectangle.exterior.coords)
    return min(math.dist(corners[0], corners[1]), math.dist(corners[1], corners[2]))


def apply(supplement):
    """Tags the canopies among the supplement's buildings. Returns how many."""
    nodes = {e['id']: (e['lat'], e['lon']) for e in supplement['elements'] if e['type'] == 'node'}
    if not nodes:
        return 0
    lat0 = next(iter(nodes.values()))[0]
    east = 111320 * math.cos(math.radians(lat0))

    def outline(element):
        ring = [nodes[n] for n in element.get('nodes', []) if n in nodes]
        if len(ring) < 4:
            return None
        shape = Polygon([(lon * east, lat * 110540) for lat, lon in ring])
        return shape if shape.is_valid and not shape.is_empty else None

    known, loose = [], []
    for element in supplement['elements']:
        own = element.get('tags') or {}
        if element['type'] != 'way' or 'building' not in own:
            continue
        shape = outline(element)
        if shape is None:
            continue
        if 'arnis:bbr_id' in own:
            known.append(shape)
        elif own['building'] == 'yes' and 'height' not in own:
            loose.append((own, shape))
    if not known:
        return 0
    tree = STRtree(known)
    found = 0
    for own, shape in loose:
        if width(shape) >= NARROW_M:
            continue
        reach = shape.buffer(TOUCH_M)
        if not any(known[i].intersects(reach) for i in tree.query(reach)):
            continue
        try:
            edge = float(own.get('arnis:eave', ''))
        except ValueError:
            edge = 0.0
        for key in MEASURED:
            own.pop(key, None)
        own['building'] = 'roof'
        own['height'] = f'{max(edge, HEIGHT_M):.1f}'
        found += 1
    if found:
        supplement.setdefault('arnis_dk', {}).setdefault('counts', {})['canopies'] = found
    return found
