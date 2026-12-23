"""The colours of every building in Denmark, measured once in the aerial photos and kept in
one file Arnis-DK looks them up in.

    python danish_data/colours.py measure --work DIR --bbox S,W,N,E [--bbox ...]
    python danish_data/colours.py measure --work DIR --places FILE --all
    python danish_data/colours.py status  --work DIR
    python danish_data/colours.py pack    --work DIR --output danmark-farver.zip
    python danish_data/colours.py show    --model danmark-farver.zip ID [ID ...]

`measure` goes through the 3 x 3 km tiles of store.py. In each it takes GeoDanmark's
buildings, finds the oblique photo that shows each of them best from the north, south, east
and west and the one from straight above, and reads the colour of the walls and of the roof,
the way skraafoto_facades.py does it: only what the camera really sees, with the shade and
the sun evened out. It reads the photos at a quarter of their size, which gives the same
colours for a small part of the download (see DETAIL). Every tile is a file of its own under
DIR/tiles, so a run can be stopped at any time and goes on where it left off, and several
runs may share a folder one after the other. A tile keeps what was measured, not what was
made of it: `pack` settles that, in minutes, so its rules can change without a new look at
the photos.

`pack` writes the model: a zip with one small table per tile (see RECORD). A building the
photos say nothing certain about has no wall colour in it, and Arnis-DK then builds it as it
would without the file.

`store.py supplement --colours FILE` looks a map's buildings up and tags them `arnis:wall`
and `arnis:roof_colour`.

The photos are Skråfoto and the heights Danmarks Højdemodel, both from DMI, Kort og Grunddata
(Klimadatastyrelsen until December 2026), the outlines GeoDanmark, use and material BBR; all
free, and named in the model (ATTRIBUTION). A Dataforsyningen token and a Datafordeler key
are needed to measure, nothing to look up.
"""
import argparse
from collections import Counter, OrderedDict, deque
from concurrent.futures import FIRST_COMPLETED, BrokenExecutor, ProcessPoolExecutor, ThreadPoolExecutor, wait
from datetime import datetime, timedelta, timezone
import gzip
import json
import math
import multiprocessing
import os
from pathlib import Path
import struct
import tempfile
import threading
import time
import zipfile

import numpy as np
import shapely
from shapely import force_2d, from_wkt

from fetch import ALIASES, bounds, download_rows, linked_rows, load_key, request_page, snapshot_time
from prepare import active, identity
import hedges
import photo_fit
import skraafoto_facades as facades

MEASURED_SCHEMA = 'arnis-dk.colours-measured/2'
SCHEMA = 'arnis-dk.colours/1'
# Goes into the file: its sources ask to be named, with the licence and that the data was changed.
ATTRIBUTION = ('Farverne er beregnet af Arnis-DK ud fra Skråfoto 2025, Danmarks Højdemodel, GeoDanmark og BBR. '
               'Data er bearbejdet. Dataejere: DMI, Kort og Grunddata (tidl. Klimadatastyrelsen), '
               'GeoDanmark (@geodanmark) og BBR. Kilde: Dataforsyningen.dk og Datafordeler.dk. Licens: CC BY 4.0.')
LICENCE = 'https://creativecommons.org/licenses/by/4.0/'
COLLECTION = 'skraafotos2025'
TILE_M = 3000
# The part of Denmark's projected square that `--all` goes through, in whole tiles.
COUNTRY = (438000, 6048000, 897000, 6405000)
CENSUS_SIDE = 5
# Failures in a row before a run waits, and for how long.
PAUSE_AFTER = 6
PAUSE_S = 600
# The photos are read at 1/DETAIL of their size, from the overviews they carry: 4 is 40 cm a
# pixel and 4 MB a photo, against 56 MB.
DETAIL = 4
# The straight-down ones are finer to begin with, and a roof is large: 60 cm will do.
DETAIL_NADIR = 8
# Pixels a metre of wall is sampled at, and the size of a height cell and tile, to match.
PX_PER_M = 3
HEIGHT_RES_M = 0.8
HEIGHT_TILE_PX = 500
# Height tiles fetched at once by one worker, and the seconds between tries of one. The service
# turned away more than it answered with seven workers asking for eight each.
HEIGHT_READERS = 2
HEIGHT_RETRIES = (2, 5, 15, 40, 90)
# Heights are fetched this far round every building: the houses that hide it from a camera or
# from the sun.
HEIGHT_REACH_M = 40.0
# Photos kept in memory by one process, in bytes.
PHOTO_MEMORY = 900_000_000
# Buildings a tile's light is measured on (skraafoto_facades.light_of).
LIGHT_SAMPLE = 200
# The brightest tenth of a well exposed photo starts at 0.37 to 0.42 in linear light (Vejle,
# Aarhus, Slagelse), of the dark ones over Odense at 0.26. A tile's walls are brought up by
# this over its photos' figure at most.
BRIGHT_SCENE = 0.5
# A tile is measured in squares this wide, whose buildings share some twenty photos.
BLOCK_M = 750
# A tile with fewer sunlit walls than this borrows the light of the nearest one that has them,
# within LIGHT_REACH_M: one farm says little about how a flight was exposed.
LIGHT_REACH_M = 20000
MIN_AREA_M2 = 6.0
# The walls of a building are read apart: onto the street in the sun and in the shade, and the
# others likewise.
READINGS = ('street sun', 'street shade', 'other sun', 'other shade')
MIN_CELLS = 3
# How far from its middle a photo is used, 0.5 being its edge.
WELL_INSIDE = 0.43
# Photos read side by side.
PHOTO_READERS = 5
# Down from the roof's edge to the first of the wall that shows, and how alike cells of one
# colour are in OkLab.
EAVES_M = 0.9
# A wall that is this much higher in the middle than at its ends is a gable.
GABLE_M = 1.2
SAME_COLOUR = 0.05
# Roads that make a wall a street front; the rest of GeoDanmark's run through yards.
NO_STREET = {'Anden vej', 'Adgangsvej', 'Fiktiv'}


# --------------------------------------------------------------------------- photos

class SmallPhoto(facades.Photo):
    """A photo read once, whole, at 1/DETAIL of its size, and kept while there is room."""

    # What lays the photo on the ground (photo_fit): set by the index it belongs to.
    fits = None
    _kept = OrderedDict()
    _lock = threading.Lock()
    _loading = {}

    def __init__(self, item):
        super().__init__(item)
        # How bright the brightest tenth of the photo starts, in linear light, once it is read.
        self.scene = None
        self.detail = DETAIL_NADIR if self.direction == 'nadir' else DETAIL

    def pixels(self):
        with self._lock:
            if self.url in self._kept:
                self._kept.move_to_end(self.url)
                return self._kept[self.url]
            loading = self._loading.setdefault(self.url, threading.Lock())
        with loading:
            with self._lock:
                if self.url in self._kept:
                    return self._kept[self.url]
            import rasterio
            for attempt in range(3):
                try:
                    with rasterio.open(self.url, overview_level=int(math.log2(self.detail)) - 1) as src:
                        image = np.moveaxis(src.read(indexes=[1, 2, 3]), 0, -1)
                    break
                except Exception:
                    if attempt == 2:
                        raise
                    time.sleep(2 ** (attempt + 1))
            with self._lock:
                self._kept[self.url] = image
                self._loading.pop(self.url, None)
                while len(self._kept) > 1 and sum(i.nbytes for i in self._kept.values()) > PHOTO_MEMORY:
                    self._kept.popitem(last=False)
            return image

    def levels(self):
        """What the haze adds, and white. The haze lifts the dark end and tints it blue: its
        size is read off the photo's darkest half per cent. White stays the camera's own. The
        brightest half per cent, which Photo takes for white, is sunlit brick and gravel in a
        photo of the country: stretched to it, a red brick wall in the sun came out white."""
        if self._levels is None:
            step = max(1, 32 // self.detail)
            small = self.pixels()[::step, ::step].reshape(-1, 3).astype(np.float32)
            low = np.percentile(small, 0.5, axis=0)
            self._levels = low, np.full(3, 255.0, dtype=np.float32)
            clear = np.clip((small - low) / (255.0 - low), 0.0, 1.0) * 255.0
            self.scene = float(np.percentile(facades.to_linear(clear) @ facades.LUMA, 90))
        return self._levels

    def _view(self, bounds, zmin, zmax, pad):
        if self.fits is not None:
            self.fits.apply(self)
        x0, y0, x1, y1 = bounds
        gx, gy, gz = np.meshgrid([x0, x1], [y0, y1], [zmin, zmax])
        c, r = self.project(gx.ravel(), gy.ravel(), gz.ravel())
        if c.max() < 0 or r.max() < 0 or c.min() > self.cols or r.min() > self.rows:
            return None
        return SmallView(self, self.pixels(), *self.levels())


class SmallView(facades.PhotoView):
    def __init__(self, photo, image, low, high):
        super().__init__(photo, image, (0, 0))
        self.low, self.span = low, np.maximum(high - low, 1.0)

    def sample(self, x, y, z):
        c, r = self.photo.project(x, y, z)
        c, r = c / self.photo.detail - 0.5, r / self.photo.detail - 0.5
        h, w = self.image.shape[:2]
        inside = (c >= 0) & (r >= 0) & (c < w - 1) & (r < h - 1)
        out = np.full(c.shape + (3,), np.nan, dtype=np.float32)
        ci, ri = np.floor(c[inside]).astype(np.int64), np.floor(r[inside]).astype(np.int64)
        fc = (c[inside] - ci).astype(np.float32)[:, None]
        fr = (r[inside] - ri).astype(np.float32)[:, None]
        img = self.image
        colour = (img[ri, ci] * (1 - fc) * (1 - fr) + img[ri, ci + 1] * fc * (1 - fr)
                  + img[ri + 1, ci] * (1 - fc) * fr + img[ri + 1, ci + 1] * fc * fr)
        out[inside] = np.clip((colour - self.low) / self.span * 255.0, 0, 255)
        return out


class Fits:
    """Corrects each photo's camera when the photo is first looked at (photo_fit.fit).
    `corners` are the tile's roof outlines with heights. A photo that shows too few roofs is
    turned as the others of its camera and flight were, here or, by `borrow`, in a tile near
    by: on a flight that is off, all are, by much the same."""

    def __init__(self, corners, borrow=None):
        self.corners, self.borrow = corners, borrow
        self.done, self.turns = set(), {}
        self.unfitted = 0
        self.lock = threading.Lock()

    @staticmethod
    def flight(photo_id):
        """Year, block and camera: '2025_83_36_2' of '2025_83_36_2_0052_00000933_100mm'."""
        return '_'.join(photo_id.split('_')[:4])

    def usual(self):
        """{flight: the median turn of its photos}, of those fitted here."""
        return {flight: np.median(turns, axis=0).tolist() for flight, turns in self.turns.items()}

    def apply(self, photo):
        with self.lock:
            if photo.id in self.done:
                return
            found = photo_fit.fit(photo, photo.pixels()[..., 1], self.corners)
            flight = self.flight(photo.id)
            if found is not None:
                turn = found[0]
                self.turns.setdefault(flight, []).append(turn)
            else:
                self.unfitted += 1
                turn = self.usual().get(flight) or (self.borrow and self.borrow(flight))
            if turn is not None and np.any(turn):
                photo.rotation = photo_fit.turned(photo.rotation, turn)
            self.done.add(photo.id)


class SmallPhotoIndex(facades.PhotoIndex):
    """The photo index with its cameras in arrays: a tile has several hundred photos, and
    each building asks for the best of them five times."""

    def __init__(self, collection, bbox, token, fits=None):
        super().__init__(collection, bbox, token, SmallPhoto)
        self.cameras, self.shared = {}, {}
        for direction, photos in self.by_direction.items():
            for photo in photos:
                photo.fits = fits
            if photos:
                self.cameras[direction] = (
                    np.stack([p.centre for p in photos]), np.stack([p.rotation for p in photos]),
                    np.array([[p.f, p.pix, p.cols, p.rows, p.ppo[0], p.ppo[1]] for p in photos]))

    def off_middle(self, direction, points):
        """How far from the middle of each photo of `direction` each of `points` (n, 3) lies: 0
        in the middle, 0.5 at the edge. As (photos, points)."""
        centre, rotation, inner = self.cameras[direction]
        f, pix, cols, rows, px, py = (column[:, None] for column in inner.T)
        u = np.einsum('kij,knj->kni', rotation, points[None] - centre[:, None])
        c = (-f * u[..., 0] / u[..., 2] + px) / pix / cols
        r = (-f * u[..., 1] / u[..., 2] + py) / pix / rows
        return np.maximum(np.abs(c), np.abs(r))

    def share(self, points):
        """Picks few photos that together show all of `points`, for `best` to choose among. A
        photo shows a square kilometre and the next one most of the same; with each building
        on the one it is nearest the middle of, a tile read 139 photos where 50 will do."""
        for direction in self.cameras:
            seen = self.off_middle(direction, points) < WELL_INSIDE
            left = seen.any(axis=0)
            picked = np.zeros(len(seen), dtype=bool)
            while left.any():
                most = int((seen & left).sum(axis=1).argmax())
                picked[most] = True
                left &= ~seen[most]
            self.shared[direction] = picked

    def best(self, direction, x, y, z):
        if direction not in self.cameras:
            return None
        off = self.off_middle(direction, np.array([[x, y, z]]))[:, 0]
        shared = self.shared.get(direction)
        if shared is not None:
            # The others come after all of the shared ones, for a photo that cannot be read.
            off = np.where(shared & (off < 0.45), off, np.where(off < 0.45, off + 0.45, 1.0))
        for k in np.argsort(off, kind='stable'):
            if off[k] >= (0.45 if shared is None else 0.9):
                return None
            photo = self.by_direction[direction][k]
            if not facades.photo_skipped(photo.url):
                return photo
        return None


# --------------------------------------------------------------------------- measuring a tile

def square(key):
    x, y = (int(value) * 1000 for value in key.split('_'))
    return x, y, x + TILE_M, y + TILE_M


def wkt_square(x0, y0, x1, y1):
    return f'POLYGON (({x0} {y0},{x1} {y0},{x1} {y1},{x0} {y1},{x0} {y0}))'


def outlines_of(rows, at):
    """{GeoDanmark id: (row, outline)} of the buildings that stand above ground."""
    found = {}
    for row in rows:
        if (not active(row, 'Anlagt', at) or row.get('geometristatus') != 'Endelig'
                or row.get('metode3D') == 'Under terræn'):
            continue
        shape = from_wkt(row['geometri']['wkt'] if isinstance(row['geometri'], dict) else row['geometri'])
        key = identity(row.get('id_lokalId'))
        if key and not shape.is_empty and shape.geom_type in ('Polygon', 'MultiPolygon') and shape.is_valid:
            found[key] = row, shape
    return found


def rings_of(key, shape, utm, edge):
    """The outline's outer rings as node ids, their corners put into `utm` and the height of
    the roof's edge there into `edge`: the form skraafoto_facades takes a building in."""
    rings = []
    for part in ([shape] if shape.geom_type == 'Polygon' else shape.geoms):
        corners = list(part.exterior.coords)[:-1]
        ids = [(key, len(rings), i) for i in range(len(corners))]
        utm.update(zip(ids, ((c[0], c[1]) for c in corners)))
        edge.update(zip(ids, (c[2] if len(c) > 2 else math.nan for c in corners)))
        rings.append(ids + ids[:1])
    return rings


def heights_for(shapes, token, api_key, workers=HEIGHT_READERS):
    """The height model with every tile round `shapes` fetched, side by side."""
    heights = facades.Heights(token, api_key, res=HEIGHT_RES_M, px=HEIGHT_TILE_PX)
    keys = set()
    for shape in shapes:
        x0, y0, x1, y1 = shape.bounds
        keys.update((tx, ty)
                    for tx in range(math.floor((x0 - HEIGHT_REACH_M) / heights.size),
                                    math.floor((x1 + HEIGHT_REACH_M) / heights.size) + 1)
                    for ty in range(math.floor((y0 - HEIGHT_REACH_M) / heights.size),
                                    math.floor((y1 + HEIGHT_REACH_M) / heights.size) + 1))
    with ThreadPoolExecutor(workers) as pool:
        list(pool.map(lambda key: heights._tile(*key), sorted(keys)))
    return heights


def bare_wall(w, eave):
    """Takes out of a sampled wall's texture what the roof covers. The outline is the edge of
    the roof, half a metre out from the wall, so the top of what lies under it is gutter and
    tiles: on a low house a third of the wall read as roof. A gable goes on up to its roof,
    and is the best wall many a house has: its columns end below the surface over them, those
    of a wall under the eaves below `eave` (metres above sea level)."""
    tops = np.minimum(np.minimum(np.r_[w['tops'][1:], w['tops'][-1:]], np.r_[w['tops'][:1], w['tops'][:-1]]), w['tops'])
    known = math.isfinite(eave) and 1.5 < eave - w['base'] < w['height'] + 3
    low = eave - w['base'] if known else float(np.median(tops)) - 0.7
    third = max(1, len(tops) // 3)
    peak = len(tops) >= 5 and tops[third:-third].max() - max(tops[0], tops[-1]) > GABLE_M
    end = (np.maximum(tops, low) if peak else np.minimum(np.full(len(tops), low), np.maximum(tops, low))) - EAVES_M
    n = w['px_per_m']
    up = w['rows'] - (np.arange(w['rows'] * n) + 0.5) / n
    hidden = up[:, None] > np.repeat(end, n)[None]
    if not hidden.all():
        w['tex'][hidden.ravel()] = np.nan


def main_colour(cells):
    """The colour most of `cells` share, the part of them that does, in per cent, and which
    they are. The median of them all lies between wall, shrub and the neighbour's roof, where nothing has
    that colour; this is the middle of the densest group. Light and shade count for less
    than hue."""
    lab = facades.oklab_from_srgb(cells) * np.array([0.6, 1.0, 1.0], dtype=np.float32)
    some = lab[np.linspace(0, len(lab) - 1, min(len(lab), 400)).astype(int)]
    near = np.linalg.norm(some[:, None] - some[None], axis=2) < SAME_COLOUR
    group = np.linalg.norm(lab - some[near.sum(axis=1).argmax()], axis=1) < SAME_COLOUR
    return np.median(cells[group], axis=0), round(100 * float(group.mean())), group


def roof_reading(ring, utm, heights, photo):
    """What the straight-down photo shows of a roof: [r, g, b of the whole (`roof_colour`), per
    cent of it that is red or brown, r, g, b of that part, r, g, b of the rest], a part that
    is not there as the whole. One roof in two coverings, or a street's houses under one
    outline, is told from a red roof in the shade by them."""
    whole = facades.roof_colour(ring, utm, heights, photo)
    if whole is None:
        return None
    pixels = facades.restore_chroma(facades.roof_pixels(ring, utm, heights, photo))
    warm = (pixels[:, 0] > pixels[:, 1]) & (pixels[:, 1] >= pixels[:, 2] * 0.9) \
        & (pixels[:, 0] - pixels[:, 2] >= 0.25 * pixels[:, 0])
    found = [*whole, 100 * float(warm.mean())]
    for part in (warm, ~warm):
        found += list(np.median(pixels[part], axis=0)) if part.sum() >= 4 else list(whole)
    return [int(v) for v in np.clip(found, 0, 255).round()]


def measured_walls(walls, light, streets, utm):
    """What a building's walls say in the tile's light, once for each of READINGS: [r, g, b,
    square metres looked at, per cent of them in that colour, and r, g, b, per cent of the
    next colour, where a tenth has one], or None where it has no such wall. The verdict on
    them is `pack`'s."""
    cells, lit, front = [], [], []
    for a, b, w in walls:
        finished = facades.finish_wall(w, light)[0].reshape(-1, 4)
        wall = finished[:, 3] == facades.CLASS_ALPHA['wall']
        cells.append(finished[wall, :3].astype(np.float32))
        lit.append(facades.lit_cells(w)[wall])
        front.append(np.full(int(wall.sum()), streets.faces(utm[a], utm[b], w['normal'])))
    cells, lit, front = np.concatenate(cells), np.concatenate(lit), np.concatenate(front)
    found = []
    for which in (front & lit, front & ~lit, ~front & lit, ~front & ~lit):
        if which.sum() < MIN_CELLS:
            found.append(None)
            continue
        colour, share, group = main_colour(cells[which])
        reading = [*(int(v) for v in colour.round()), int(which.sum()), share]
        if (~group).sum() >= max(MIN_CELLS, 0.1 * len(group)):
            other, of_rest, _ = main_colour(cells[which][~group])
            reading += [*(int(v) for v in other.round()), round(of_rest * float((~group).mean()))]
        found.append(reading)
    return found


def light_doc(light, walls):
    return {'gain': [round(float(v), 4) for v in light.gain],
            'split': None if light.split is None else round(light.split, 5),
            'exposure': round(light.exposure, 4), 'chroma': round(light.chroma, 4), 'walls': walls}


def light_from(doc):
    return facades.Light(np.array(doc['gain'], dtype=np.float32), doc['split'], doc['exposure'], doc['chroma'])


def sunlit_walls(samples):
    """How many of `samples` have three square metres of wall in the sun."""
    return sum(int((w['lit'] & ~np.isnan(w['tex']).any(axis=1)).sum() >= 3 * w['px_per_m'] ** 2) for w in samples)


def measure_tile(key, api_key, token, collection=COLLECTION, near=None, transport=request_page, area=None):
    """Everything the photos say of the buildings whose middle lies in tile `key` (or in
    `area`, a UTM box). `near` (a Neighbours) lends what a tile with few houses cannot find
    out for itself."""
    started = time.time()
    at = snapshot_time()
    x0, y0, x1, y1 = area or square(key)
    doc = {'schema': MEASURED_SCHEMA, 'tile': key, 'collection': collection, 'snapshot': at.isoformat(),
           'light': None, 'buildings': {}}
    where = {'geometri': {'intersects': {'wkt': wkt_square(x0, y0, x1, y1), 'crs': 25832}},
             'status': {'eq': 'Anlagt'}, 'geometristatus': {'eq': 'Endelig'}}
    found = outlines_of(download_rows('GEODKV', where, at, api_key, transport), at)
    mine = {}
    for name, (row, shape) in found.items():
        middle = shape.centroid
        if x0 <= middle.x < x1 and y0 <= middle.y < y1 and shape.area >= MIN_AREA_M2:
            mine[name] = row, shape
    if not mine:
        return doc
    with ThreadPoolExecutor(4) as pool:
        register = pool.submit(linked_rows, 'BBR', [row.get('BBRUUID') for row, _ in mine.values()], at, api_key,
                               transport)
        roads = pool.submit(hedges.download, 'GEODKV_Vejmidte',
                            'id_lokalId status geometristatus geometri { wkt crs } vejmidtetype vejkategori',
                            wkt_square(x0, y0, x1, y1), at, api_key, transport)
        ground = pool.submit(heights_for, [shape for _, shape in mine.values()], token, api_key)
        west, south, east, north = TO_WGS84.transform_bounds(x0, y0, x1, y1, densify_pts=21)
        fits = Fits([np.array(part.exterior.coords) for _, shape in found.values() if shape.has_z
                     for part in getattr(shape, 'geoms', [shape])], near and near.turn)
        index = SmallPhotoIndex(collection, (south, west, north, east), token, fits)
        register = {identity(row['id_lokalId']): {ALIASES.get(k, k): v for k, v in row.items()}
                    for row in register.result() if active(row, '6', at)}
        lines = [force_2d(from_wkt(row['geometri']['wkt'])) for row in roads.result()
                 if row.get('vejmidtetype') == 'Vej' and row.get('vejkategori') not in NO_STREET]
        heights = ground.result()
    fetched = time.time() - started
    streets = facades.Streets(lines, [shape for _, shape in found.values()])

    # Square by square, back and forth: neighbours share their photos.
    def block(name):
        middle = mine[name][1].centroid
        row, col = int((middle.y - y0) // BLOCK_M), int((middle.x - x0) // BLOCK_M)
        return row, col if row % 2 == 0 else -col
    order = sorted(mine, key=lambda name: (block(name), name))
    middles = np.array([(m.x, m.y) for m in (mine[name][1].centroid for name in order)])
    index.share(np.column_stack([middles, np.nan_to_num(heights.sample(*middles.T, 1), nan=20.0)]))
    utm, edge = {}, {}
    rings = {name: rings_of(name, mine[name][1], utm, edge) for name in order}
    failed = Counter()

    def fetch_photos(names):
        """The photos these buildings are seen best on, side by side before they are needed."""
        photos = {}
        for name in names:
            middle = mine[name][1].centroid
            height = float(np.nan_to_num(heights.sample([middle.x], [middle.y], 1)[0])) - 2.0
            for direction in facades.DIRECTIONS + ('nadir',):
                photo = index.best(direction, middle.x, middle.y, height)
                if photo is not None:
                    photos[photo.id] = photo

        def load(photo):
            try:
                photo.pixels()
            except Exception as error:  # noqa: BLE001
                facades.skip_photo(photo, error)
        with ThreadPoolExecutor(PHOTO_READERS) as pool:
            list(pool.map(load, photos.values()))

    def sample(name):
        try:
            return facades.sample_building(rings[name], utm, heights, index, PX_PER_M, roof_reading)
        except Exception as error:  # noqa: BLE001 - one odd outline must not end a tile
            failed[f'{type(error).__name__}: {error}'[:120]] += 1
            return [], None
    # Every building is sampled before the light is known, and kept as small as it goes: the
    # photos then pass through memory once.
    spread = set(order[::max(1, len(order) // LIGHT_SAMPLE)])
    sampled, lit, last = {}, [], None
    for number, name in enumerate(order):
        if block(name) != last:
            last = block(name)
            fetch_photos([other for other in order[number:number + 5000] if block(other) == last])
        walls, roof = sample(name)
        for a, b, w in walls:
            bare_wall(w, min(edge[a], edge[b]))
        if name in spread:
            lit += [w for _, _, w in walls]
        for _, _, w in walls:
            w['tex'] = w['tex'].astype(np.float16)
            w['direct'] = w['direct'].astype(np.float16)
        sampled[name] = walls, roof
    lit = [{**w, 'tex': w['tex'].astype(np.float32)} for w in lit]
    # Where no house is white the brightest walls are brick, and brought up to white they read
    # so: the hospital in Aarhus. The photos' own brightness says how dark the flight was.
    scenes = [photo.scene for direction in facades.DIRECTIONS for photo in index.by_direction[direction]
              if photo.scene is not None]
    most = BRIGHT_SCENE / max(float(np.median(scenes)), 1e-3) if scenes else 1.0
    light = facades.light_of(lit, float(np.clip(most, 1.0, facades.MAX_EXPOSURE)))[0]
    doc['light'] = light_doc(light, sunlit_walls(lit))
    if doc['light']['walls'] < facades.MIN_WALLS and near is not None:
        other = near.light(key)
        if other is not None:
            light = light_from(other[1])
            doc['light'] = {**other[1], 'walls': doc['light']['walls'], 'from': other[0]}
    for name in order:
        walls, roof = sampled.pop(name)
        for _, _, w in walls:
            w['tex'] = w['tex'].astype(np.float32)
        row = register.get(identity(mine[name][0].get('BBRUUID')), {})
        doc['buildings'][name] = [
            row.get('byg032YdervæggensMateriale') and str(row['byg032YdervæggensMateriale']),
            row.get('byg021BygningensAnvendelse') and str(row['byg021BygningensAnvendelse']),
            round(mine[name][1].area),
            measured_walls(walls, light, streets, utm) if walls else None,
            roof]
    doc['turns'] = {flight: [round(v, 6) for v in turn] for flight, turn in fits.usual().items()}
    doc['photos'] = [len(fits.done), fits.unfitted]
    doc['failed'] = dict(failed)
    doc['skipped_photos'] = len(facades.skipped_photos())
    doc['seconds'] = [round(fetched, 1), round(time.time() - started - fetched, 1)]
    return doc


# --------------------------------------------------------------------------- the verdict

def hsv(rgb):
    """Hue in degrees, saturation and value, as `hsv` in src/danish_buildings.rs."""
    r, g, b = (v / 255.0 for v in rgb)
    high, low = max(r, g, b), min(r, g, b)
    delta = high - low
    if not delta:
        hue = 0.0
    elif high == r:
        hue = 60.0 * (((g - b) / delta) % 6.0)
    elif high == g:
        hue = 60.0 * ((b - r) / delta + 2.0)
    else:
        hue = 60.0 * ((r - g) / delta + 4.0)
    return hue, 0.0 if not high else delta / high, high


def wall_reading(rgb, brick_built):
    """What a measured colour says a wall is: 'red' or 'yellow' brick, 'paint' in that colour,
    or None. The rules and limits of `facade_wall` in src/danish_buildings.rs, which reads
    the colours of a facade export; keep the two alike."""
    hue, saturation, value = hsv(rgb)
    red = not 32.0 <= hue < 340.0
    cool = 80.0 <= hue < 330.0
    if value < 0.30:
        return None
    if cool and saturation >= 0.12:
        return 'paint' if value >= 0.80 and saturation < 0.30 else None
    if saturation >= 0.35 and not 32.0 <= hue < 350.0:
        return 'red'
    if brick_built:
        if red and (saturation >= 0.16 or (saturation >= 0.12 and value < 0.86)):
            return 'red'
        if not red and not cool and 0.26 <= saturation < 0.55:
            return 'yellow'
        if saturation < 0.12 and (value < 0.60 or (red and saturation >= 0.06 and value < 0.80)):
            return None
    return 'paint'


# The least of a wall's cells that must have its colour, in per cent, and how many cells.
SURE_SHARE = 30
SURE_CELLS = 4
# What a square metre of wall counts for in each of READINGS. A colour lifted out of the shade
# is the less sure one, and the front is what people know a house by.
WEIGHTS = (2.0, 1.0, 1.5, 0.6)
# And of a house in a town's row: its yard side is often another colour than its front.
WEIGHTS_IN_ROW = (3.0, 1.5, 0.7, 0.3)
# BBR's houses that stand in a garden: farm, detached house, holiday home, and the garage and
# shed beside them. All their sides are built alike.
FREE_STANDING = {'110', '120', '121', '122', '510', '585', '910', '920', '930', '940'}
# The colour that wins has to have this part of what was read.
SURE_LEAD = 0.5
# Lifted out of the shade a white wall reads faintly yellow: only a stronger yellow is one.
YELLOW_IN_SHADE = 0.40
# Red brick measures 0.21 and up in saturation, yellow and grey brick in a haze up to 0.18 with
# the same faint red in it. `wall_reading` calls both red, for the paler photos it was made on.
RED_FROM = 0.20


def growth(rgb):
    """Whether a colour is that of grass or a hedge rather than of any wall."""
    hue, saturation, value = hsv(rgb)
    return 52.0 <= hue < 170.0 and saturation >= 0.30 and value < 0.80


def wall_verdict(readings, material, use):
    """('red' | 'yellow' | 'paint', colour) of a building from its READINGS, or None when they
    say nothing certain: too few cells, too mixed, or a colour no wall has. The sides vote by
    how much wall they show: a brick house with a white porch in the sun is brick."""
    if not readings:
        return None
    weights = WEIGHTS if use in FREE_STANDING or use is None else WEIGHTS_IN_ROW
    votes, best = Counter(), {}
    for reading, weight, sun in zip(readings, weights, (True, False, True, False)):
        if reading is None or reading[3] < SURE_CELLS or reading[4] < SURE_SHARE or growth(reading[:3]):
            continue
        kind = wall_reading(reading[:3], material == '1')
        hue, saturation, value = hsv(reading[:3])
        if kind == 'yellow' and not sun and saturation < YELLOW_IN_SHADE:
            continue
        if kind == 'red' and saturation < RED_FROM:
            continue
        # Nor is a tint of paint to be trusted there: a dark timber house read orange, a grey
        # one green.
        if kind == 'paint' and not sun and (saturation >= 0.30 or (saturation >= 0.12 and 60.0 <= hue < 170.0)):
            continue
        if kind is None:
            # A dark side says no colour, but that the house is not light all round; a blue one
            # is a light wall under the sky as often as not, and says nothing.
            if value >= 0.30 or (80.0 <= hue < 330.0 and saturation >= 0.25):
                continue
            kind = 'dark'
        count = weight * reading[3] * reading[4] / 100
        votes[kind] += count
        if count > best.get(kind, (0,))[0]:
            best[kind] = count, tuple(reading[:3])
    if not votes:
        return None
    kind, count = votes.most_common(1)[0]
    return (kind, best[kind][1]) if kind != 'dark' and count >= SURE_LEAD * sum(votes.values()) else None


# Per cent of a roof that is red or brown from where on it is a red one; and where the rest of
# it is so dark that it can only be shade.
RED_ROOF_SHARE = 42
RED_ROOF_SHARE_IN_SHADE = 25
ROOF_SHADE = 50


def red_roof(reading):
    """Whether a `roof_reading` is of a red or brown roof. The shaded slope of a red one is
    near black; a grey rest that is lighter is a covering of its own."""
    share, red, rest = reading[3], reading[4:7], reading[7:10]
    _, saturation, value = hsv(red)
    clear = saturation >= 0.45 and value >= 0.45
    return share >= (RED_ROOF_SHARE_IN_SHADE if clear and max(rest) < ROOF_SHADE else RED_ROOF_SHARE)


def is_warm(rgb):
    hue, saturation, _ = hsv(rgb)
    return saturation >= 0.15 and not 80.0 <= hue < 330.0


def sky_on_roofs(roofs):
    """The tint the sky leaves on a tile's roofs, in OkLab: the middle one of those that are
    not red or brown. Slate, felt and fibre cement are grey, and that is most of them; under
    a clear sky they all measured blue."""
    cool = [rgb for rgb in roofs if not is_warm(rgb)]
    if len(cool) < 20:
        return None
    return np.median(facades.oklab_from_srgb(np.array(cool, dtype=np.float32))[:, 1:], axis=0)


def roof_verdict(rgb, sky=None):
    """A roof's colour as it is built, or None where it cannot be a roof's own: the green of a
    tree over it, or deep shade (`roof_colour_reads` in src/danish_buildings.rs). A cool one
    loses the tint of the `sky` and the saturation that was given back for tiles."""
    if rgb is None:
        return None
    if len(rgb) > 3:
        red = red_roof(rgb)
        whole, part = rgb[:3], rgb[4:7] if red else rgb[7:10]
        # The whole's colour is its sunlit side's, unless that is the shade or the other covering.
        rgb = whole if is_warm(whole) == red and max(whole) >= 0.7 * max(part) else part
    if is_warm(rgb):
        _, saturation, value = hsv(rgb)
        return None if growth(rgb) or (0.16 <= value < 0.30 and saturation >= 0.25) else tuple(rgb)
    lab = facades.oklab_from_srgb(np.array([rgb], dtype=np.float32))
    lab[:, 1:] = (lab[:, 1:] - (0 if sky is None else sky)) / facades.CHROMA_GAIN
    plain = tuple(int(v) for v in facades.srgb_from_oklab(lab)[0].round())
    hue, saturation, value = hsv(plain)
    return None if value >= 0.30 and saturation >= 0.15 and 80.0 <= hue < 170.0 else plain


# --------------------------------------------------------------------------- the run

def measured_path(work, key):
    return Path(work) / 'tiles' / key.split('_')[0] / f'{key}.json.gz'


def write_atomic(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    handle, temporary = tempfile.mkstemp(prefix=path.name + '.', suffix='.tmp', dir=path.parent)
    try:
        with os.fdopen(handle, 'wb') as out:
            out.write(data)
        os.replace(temporary, path)
    finally:
        Path(temporary).unlink(missing_ok=True)


def read_measured(path):
    with gzip.open(path, 'rt', encoding='utf-8') as src:
        doc = json.load(src)
    if doc.get('schema') != MEASURED_SCHEMA:
        raise ValueError(f'{path} is not a tile of measured colours')
    return doc


def distance(one, other):
    a, b = square(one), square(other)
    return math.hypot(a[0] - b[0], a[1] - b[1])


class Neighbours:
    """What the measured tiles near `key` know that a tile with few houses does not: the light
    of their flight and how its cameras were off."""

    def __init__(self, work, key):
        self.docs = []
        reach = LIGHT_REACH_M // TILE_M
        x, y = (int(v) for v in key.split('_'))
        side = TILE_M // 1000
        keys = [f'{x + side * i}_{y + side * j}' for i in range(-reach, reach + 1) for j in range(-reach, reach + 1)
                if i or j]
        for other in sorted(keys, key=lambda k: distance(k, key)):
            path = measured_path(work, other)
            if path.exists():
                self.docs.append((other, path))
        self.read = {}

    def _doc(self, other, path):
        if other not in self.read:
            doc = read_measured(path)
            self.read[other] = {'light': doc['light'], 'turns': doc.get('turns', {})}
        return self.read[other]

    def light(self, key):
        for other, path in self.docs:
            light = self._doc(other, path)['light']
            if light and 'from' not in light and light['walls'] >= facades.MIN_WALLS:
                return other, light
        return None

    def turn(self, flight):
        for other, path in self.docs[:24]:
            turn = self._doc(other, path)['turns'].get(flight)
            if turn is not None:
                return turn
        return None


def step_aside():
    """Below normal priority, so the machine stays usable for the days a country takes."""
    if os.name == 'nt':
        import ctypes
        kernel = ctypes.windll.kernel32
        kernel.GetCurrentProcess.restype = ctypes.c_void_p
        kernel.SetPriorityClass(ctypes.c_void_p(kernel.GetCurrentProcess()), 0x4000)
    else:
        os.nice(10)


def start_worker():
    import signal
    import warnings
    step_aside()
    # Ctrl+C is for the run itself, which then ends its workers (`stop_now`).
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    warnings.filterwarnings('ignore')
    hedges.RETRY_DELAYS = HEIGHT_RETRIES
    # The photos are read over HTTP, one overview in one go.
    for name, value in (('GDAL_DISABLE_READDIR_ON_OPEN', 'EMPTY_DIR'), ('CPL_VSIL_CURL_ALLOWED_EXTENSIONS', '.tif'),
                        ('GDAL_HTTP_MERGE_CONSECUTIVE_RANGES', 'YES'), ('GDAL_HTTP_MULTIRANGE', 'YES'),
                        ('GDAL_HTTP_TIMEOUT', '120'), ('GDAL_CACHEMAX', '64'),
                        ('CPL_VSIL_CURL_CACHE_SIZE', '16777216'), ('CPL_VSIL_CURL_NON_CACHED', '/vsicurl/')):
        os.environ.setdefault(name, value)


def stop_now(code):
    """Ends the run and its workers at once, whatever they are waiting for. Nothing is lost
    but the tiles at hand: a tile is written whole or not at all."""
    for child in multiprocessing.active_children():
        child.terminate()
    os._exit(code)


def run_tile(work, key, credentials, collection):
    """Measures and saves one tile; returns (buildings, seconds) or raises."""
    token = hedges.load_token(credentials)
    started = time.time()
    doc = measure_tile(key, load_key(credentials), token, collection, Neighbours(work, key))
    # Photos that would not open would leave holes nobody sees: such a tile is measured again.
    if doc['buildings'] and doc.get('skipped_photos', 0) > 0.2 * max(1, doc['photos'][0]):
        raise ValueError(f"{doc['skipped_photos']} photos could not be read")
    write_atomic(measured_path(work, key), gzip.compress(
        json.dumps(doc, separators=(',', ':'), allow_nan=False).encode('utf-8'), 6))
    return len(doc['buildings']), time.time() - started


def country_keys():
    x0, y0, x1, y1 = COUNTRY
    return [f'{x // 1000}_{y // 1000}' for x in range(x0, x1, TILE_M) for y in range(y0, y1, TILE_M)]


def as_they_finish(jobs):
    """The jobs of the set or dict `jobs` as they finish, those put into it meanwhile
    included. It looks up every second: Windows lets no Ctrl+C through to a wait without
    an end."""
    while jobs:
        done = wait(jobs, timeout=1, return_when=FIRST_COMPLETED).done
        if done:
            yield next(iter(done))


def census_path(work):
    return Path(work) / 'buildings-per-tile.json'


def census(work, api_key, transport=request_page, workers=6, log=print):
    """Which tiles of the country have buildings, as {tile: 1 or 0}, asked for one building at
    a time and kept. Most are sea, or Sweden and Germany: CENSUS_SIDE tiles square are asked
    about first, and only those with a building in them tile by tile."""
    path = census_path(work)
    known = json.loads(path.read_text(encoding='utf-8')) if path.exists() else {}
    at = snapshot_time()
    query = '''query Any($where: GEODKV_BygningFilterInput!, $at: DafDateTime!) {
      GEODKV_Bygning(first: 1, registreringstid: $at, virkningstid: $at, where: $where) { nodes { id_lokalId } } }'''

    def ask(area):
        where = {'geometri': {'intersects': {'wkt': wkt_square(*area), 'crs': 25832}}, 'status': {'eq': 'Anlagt'}}
        doc = transport('GEODKV', query, {'where': where, 'at': at.isoformat()}, api_key)
        return bool(doc['data']['GEODKV_Bygning']['nodes'])

    todo = [key for key in country_keys() if key not in known]
    side = CENSUS_SIDE * TILE_M
    blocks = {}
    for key in todo:
        x, y = square(key)[:2]
        blocks.setdefault((x // side * side, y // side * side), []).append(key)

    def look(item):
        (x, y), keys = item
        if not ask((x, y, x + side, y + side)):
            return dict.fromkeys(keys, 0)
        return {key: int(ask(square(key))) for key in keys}
    pool = ThreadPoolExecutor(workers)
    try:
        jobs = {pool.submit(look, item) for item in blocks.items()}
        for done, job in enumerate(as_they_finish(jobs), 1):
            jobs.remove(job)
            known.update(job.result())
            if done % 50 == 0 or done == len(blocks):
                write_atomic(path, json.dumps(known).encode())
                log(f'Looking for land: {done}/{len(blocks)} squares', flush=True)
    finally:
        pool.shutdown(wait=False, cancel_futures=True)
    return [key for key in country_keys() if known.get(key)]


def measure(work, keys, credentials, workers=2, collection=COLLECTION, log=print, limit=None, tile=run_tile,
            pause=time.sleep):
    """Measures the tiles of `keys` that `work` lacks, `workers` at a time. A tile that fails
    is logged and tried once more at the end; what fails again is left for the next run. After
    PAUSE_AFTER failures in a row, as when the net is down, the run waits before it goes on,
    and a worker that dies takes only its own tile with it. Returns (measured, failed)."""
    todo = [key for key in dict.fromkeys(keys) if not measured_path(work, key).exists()][:limit]
    log(f'{len(todo)} of {len(keys)} tiles to measure, {workers} at a time', flush=True)
    started, houses, done = time.time(), 0, 0
    tries, queue, in_a_row = Counter(), deque(todo), 0
    failed = []
    # The workers are the parallel part; numpy's own threads on top of them only got in the way.
    os.environ.setdefault('OPENBLAS_NUM_THREADS', '1')
    while queue:
        # A worker is made anew now and then: GDAL and numpy hold on to memory over days.
        pool = ProcessPoolExecutor(max(1, workers), initializer=start_worker, max_tasks_per_child=25)
        try:
            waiting = {}
            broken = False
            while waiting or (queue and not broken):
                while queue and not broken and len(waiting) < workers:
                    key = queue.popleft()
                    try:
                        waiting[pool.submit(tile, work, key, credentials, collection)] = key
                    except BrokenExecutor:
                        queue.appendleft(key)
                        broken = True
                if not waiting:
                    break
                job = next(as_they_finish(waiting))
                key = waiting.pop(job)
                try:
                    count, seconds = job.result()
                except Exception as error:  # noqa: BLE001 - one tile must not end a week's run
                    broken = broken or isinstance(error, BrokenExecutor)
                    tries[key] += 1
                    in_a_row += 1
                    again = tries[key] < 2
                    (queue if again else failed).append(key)
                    log(f'{key} failed{", tried again later" if again else ""}: {type(error).__name__}: '
                        f'{str(error)[:200]}', flush=True)
                    if in_a_row >= PAUSE_AFTER:
                        log(f'{in_a_row} failures in a row: waiting {PAUSE_S // 60} minutes', flush=True)
                        pause(PAUSE_S)
                        in_a_row = 0
                    continue
                done, houses, in_a_row = done + 1, houses + count, 0
                left = (time.time() - started) / done * (len(todo) - done)
                log(f'{key}: {count} buildings in {seconds:.0f} s; {done}/{len(todo)} tiles, {houses} buildings, '
                    f'about {timedelta(seconds=round(left))} left', flush=True)
        finally:
            pool.shutdown(wait=False, cancel_futures=True)
    return done, failed


# --------------------------------------------------------------------------- the model

# One building in the model: its GeoDanmark id, what its wall is, the wall's colour and the
# roof's. A wall of 0 has no certain colour, nor has a roof whose flag (128) is not set.
RECORD = struct.Struct('<QB3B3B')
WALL_CODES = {'red': 1, 'yellow': 2, 'paint': 3}
WALL_NAMES = {code: name for name, code in WALL_CODES.items()}
ROOF_FLAG = 128


def packed(doc):
    """A measured tile as records in the order of their ids, and what they hold."""
    counts = Counter()
    records = []
    sky = sky_on_roofs([entry[4][-3:] for entry in doc['buildings'].values() if entry[4]])
    for name, (material, use, _, readings, roof) in doc['buildings'].items():
        counts['buildings'] += 1
        wall, roof = wall_verdict(readings, material, use), roof_verdict(roof, sky)
        if not name.isdigit() or (wall is None and roof is None):
            continue
        kind, colour = wall or (None, (0, 0, 0))
        counts['roofs'] += roof is not None
        if wall is not None:
            counts.update(('walls', f'wall_{kind}'))
        records.append((int(name), WALL_CODES.get(kind, 0) | (ROOF_FLAG if roof else 0), *colour, *(roof or (0, 0, 0))))
    return b''.join(RECORD.pack(*record) for record in sorted(records)), counts


def pack(work, output, log=print):
    """Writes the model from every measured tile in `work`."""
    paths = sorted((Path(work) / 'tiles').glob('*/*.json.gz'))
    totals, collections = Counter(), Counter()
    output = Path(output)
    output.parent.mkdir(parents=True, exist_ok=True)
    temporary = output.with_name(output.name + '.tmp')
    with zipfile.ZipFile(temporary, 'w', zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
        for path in paths:
            doc = read_measured(path)
            # Written for tiles without a building as well: measured, and nothing there.
            table, counts = packed(doc)
            entry = zipfile.ZipInfo(f"tiles/{doc['tile']}", (2026, 1, 1, 0, 0, 0))
            entry.compress_type = zipfile.ZIP_DEFLATED
            archive.writestr(entry, table)
            totals.update(counts)
            totals['tiles'] += 1
            collections[doc['collection']] += 1
        about = {'schema': SCHEMA, 'made': datetime.now(timezone.utc).isoformat(timespec='seconds'),
                 'photos': dict(collections), 'counts': dict(totals),
                 'attribution': ATTRIBUTION, 'licence': LICENCE}
        archive.writestr('model.json', json.dumps(about, indent=1, ensure_ascii=False))
    os.replace(temporary, output)
    log(f'{output}: {output.stat().st_size / 1e6:.1f} MB, {dict(totals)}')
    return about


class Model:
    """The colour file, looked up tile by tile."""

    def __init__(self, path):
        self.archive = zipfile.ZipFile(path)
        self.about = json.loads(self.archive.read('model.json'))
        if self.about.get('schema') != SCHEMA:
            raise ValueError(f'{path} is not a colour model of this version')
        self.names = set(self.archive.namelist())

    def close(self):
        self.archive.close()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def tile(self, key):
        """{GeoDanmark id: (wall, wall colour, roof colour)} of a tile; {} where none was
        measured."""
        name = f'tiles/{key}'
        if name not in self.names:
            return {}
        found = {}
        for number, code, *rgb in RECORD.iter_unpack(self.archive.read(name)):
            wall = WALL_NAMES.get(code & ~ROOF_FLAG)
            found[str(number)] = (wall, tuple(rgb[:3]) if wall else None, tuple(rgb[3:]) if code & ROOF_FLAG else None)
        return found

    def around(self, keys):
        """The buildings of `keys` and the tiles next to them: a building on the edge of a map
        is kept with the tile its middle lies in."""
        side = TILE_M // 1000
        wanted = {f'{int(x) + side * i}_{int(y) + side * j}' for x, y in (key.split('_') for key in keys)
                  for i in (-1, 0, 1) for j in (-1, 0, 1)}
        found = {}
        for key in sorted(wanted):
            found.update(self.tile(key))
        return found


WALL_TAG = 'arnis:wall'
ROOF_TAG = 'arnis:roof_colour'


def tags(entry, roof_material=None):
    """The tags of a building from its entry in the model: `arnis:wall` is "red", "yellow" or
    the colour of its paint as #rrggbb. A clay tile roof that is grey here is black tile: a
    red one is known by its sunlit side (`roof_colour`), whatever lies in the shade. The
    generator lays clay in reds alone and takes a grey one for red in the shade, so a black
    roof is given as concrete tiles, which it has in dark grey."""
    wall, colour, roof = entry
    found = {}
    if wall:
        found[WALL_TAG] = '#%02x%02x%02x' % colour if wall == 'paint' else wall
    if roof:
        found[ROOF_TAG] = '#%02x%02x%02x' % roof
        if roof_material == 'roof_tiles' and not is_warm(roof):
            found['roof:material'] = 'concrete_tiles'
    return found


# Two buildings are built together when this many metres of their outlines lie side by side.
SHARED_WALL_M = 3.0
SIDE_BY_SIDE_M = 0.6
# From this year on neighbours of one year, material and height are one build and wear one
# wall. Older rows are houses of their own that the register gives the same round year.
ROWS_FROM = '1930'
OPEN_SIDED = {'greenhouse', 'carport', 'roof'}


def outlines_in(supplement):
    """(tags, outline in metres) of the supplement's single-outline buildings."""
    where = {e['id']: (e['lon'], e['lat']) for e in supplement['elements'] if e['type'] == 'node'}
    ways = [e for e in supplement['elements'] if e['type'] == 'way' and len(e.get('nodes', ())) >= 4
            and 'building' in (e.get('tags') or {}) and 'arnis:geodanmark_id' in e['tags']
            and e['tags']['building'] not in OPEN_SIDED and all(n in where for n in e['nodes'])]
    if not ways:
        return [], np.array([])
    corners = np.array([where[n] for e in ways for n in e['nodes']])
    xy = np.stack(TO_UTM.transform(corners[:, 0], corners[:, 1]), axis=1)
    of = np.repeat(np.arange(len(ways)), [len(e['nodes']) for e in ways])
    shapes = shapely.polygons(shapely.linearrings(xy, indices=of))
    return [e['tags'] for e in ways], shapely.make_valid(shapes)


def groups_of(count, pairs):
    """The groups of two and more that `pairs` join."""
    root = list(range(count))

    def top(i):
        while root[i] != i:
            root[i] = root[root[i]]
            i = root[i]
        return i
    for a, b in pairs:
        a, b = sorted((top(int(a)), top(int(b))))
        root[b] = a
    groups = {}
    for i in range(count):
        groups.setdefault(top(i), []).append(i)
    return [members for members in groups.values() if len(members) > 1]


def built_as(own):
    year, material = own.get('start_date', '')[:4], own.get('building:material')
    return (year, material, own.get('building:levels')) if year >= ROWS_FROM and material else None


def agree(supplement):
    """Gives what is built on to a house the house's colours, and the houses of one build one
    wall, as `share_looks` and `agree_on_walls` in src/danish_buildings.rs do with other marks.
    A lean-to of three square metres of wall reads as anything, and a terrace read a house at
    a time came out striped."""
    own, shapes = outlines_in(supplement)
    if not own:
        return
    tree = shapely.STRtree(shapes)
    a, b = tree.query(shapes, predicate='dwithin', distance=SIDE_BY_SIDE_M)
    kin = np.array([i < j and ((own[i].get('arnis:address') or i) == (own[j].get('arnis:address') or j)
                               or (built_as(own[i]) or i) == (built_as(own[j]) or j))
                    for i, j in zip(a.tolist(), b.tolist())], dtype=bool)
    a, b = a[kin], b[kin]
    side = shapely.length(shapely.intersection(shapely.boundary(shapes[a]), shapely.buffer(shapes[b], SIDE_BY_SIDE_M)))
    pairs = [(i, j) for i, j, shared in zip(a.tolist(), b.tolist(), side.tolist()) if shared >= SHARED_WALL_M]
    area = shapely.area(shapes)

    additions = set()
    for members in groups_of(len(own), [(i, j) for i, j in pairs
                                        if own[i].get('arnis:address') and own[i].get('arnis:address') == own[j].get('arnis:address')]):
        house = max(members, key=lambda i: ('building:levels' in own[i], area[i], -i))
        for i in members:
            if i == house:
                continue
            additions.add(i)
            if own[i].get('building:material') in (None, own[house].get('building:material')):
                own[i].pop(WALL_TAG, None)
                if WALL_TAG in own[house]:
                    own[i][WALL_TAG] = own[house][WALL_TAG]
            if ROOF_TAG in own[house] and own[i].get('roof:material') in (None, own[house].get('roof:material')):
                own[i].setdefault(ROOF_TAG, own[house][ROOF_TAG])

    def eaves_agree(i, j):
        try:
            return abs(float(own[i]['arnis:eave']) - float(own[j]['arnis:eave'])) <= 1.0
        except (KeyError, ValueError):
            return True
    for members in groups_of(len(own), [(i, j) for i, j in pairs if i not in additions and j not in additions
                                        and built_as(own[i]) and built_as(own[i]) == built_as(own[j])
                                        and eaves_agree(i, j)]):
        ground = Counter()
        for i in members:
            if WALL_TAG in own[i]:
                ground[own[i][WALL_TAG][0]] += area[i]   # 'r', 'y' or '#'
        if ground:
            most = ground.most_common(1)[0][0]
            owner = max((i for i in members if own[i].get(WALL_TAG, ' ')[0] == most), key=lambda i: (area[i], -i))
            for i in members:
                own[i][WALL_TAG] = own[owner][WALL_TAG]


def apply(supplement, model, keys):
    """Tags the supplement's buildings with the colours the model has of them. Returns how
    many it tagged."""
    known = model.around(keys)
    tagged = 0
    for element in supplement['elements']:
        own = element.get('tags') or {}
        entry = known.get(own.get('arnis:geodanmark_id')) if 'building' in own else None
        if entry is not None:
            own.update(tags(entry, own.get('roof:material')))
            tagged += 1
    if tagged:
        agree(supplement)
    supplement['arnis_dk'].setdefault('counts', {})['measured_colours'] = tagged
    if tagged:
        supplement['arnis_dk']['attribution'] += '; Skråfoto (Klimadatastyrelsen)'
    return tagged


# --------------------------------------------------------------------------- command line

def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest='command', required=True)
    run = commands.add_parser('measure', help='Measure the tiles the folder lacks; stop and start again at will')
    run.add_argument('--work', type=Path, required=True)
    run.add_argument('--bbox', action='append', default=[], help='S,W,N,E; may be repeated, measured in this order')
    run.add_argument('--places', type=Path, help='A file with one S,W,N,E a line, measured in this order')
    run.add_argument('--all', action='store_true', help='Every tile of Denmark, after the places named')
    run.add_argument('--workers', type=int, default=2, help='Tiles at once; each takes about 2 GB of memory')
    run.add_argument('--limit', type=int, help='Stop after this many tiles')
    run.add_argument('--collection', default=COLLECTION)
    run.add_argument('--credentials-file', type=Path)
    state = commands.add_parser('status', help='What has been measured')
    state.add_argument('--work', type=Path, required=True)
    packing = commands.add_parser('pack', help='Write the model from the measured tiles')
    packing.add_argument('--work', type=Path, required=True)
    packing.add_argument('--output', type=Path, required=True)
    show = commands.add_parser('show', help='What the model says of some buildings')
    show.add_argument('--model', type=Path, required=True)
    show.add_argument('ids', nargs='+', help='GeoDanmark ids')
    args = parser.parse_args(argv)
    try:
        if args.command == 'measure':
            token = hedges.load_token(args.credentials_file)
            if not token:
                parser.exit(1, 'A Dataforsyningen token is needed: DATAFORSYNINGEN_TOKEN or --credentials-file\n')
            boxes = args.bbox
            if args.places:
                lines = (line.split('#')[0].strip() for line in args.places.read_text(encoding='utf-8').splitlines())
                boxes = boxes + [line for line in lines if line]
            if not boxes and not args.all:
                parser.error('measure needs --bbox, --places or --all')
            keys = [key for value in boxes for key in tile_keys(bounds(value, math.inf))]
            if args.all:
                keys += census(args.work, load_key(args.credentials_file))
            print('Ctrl+C stops the run; the same command goes on where it stopped.', flush=True)
            done, failed = measure(args.work, list(dict.fromkeys(keys)), args.credentials_file, args.workers,
                                   args.collection, limit=args.limit)
            print(f'{done} tiles measured, {len(failed)} failed.')
            if failed:
                parser.exit(1, 'Run measure again to retry them.\n')
        elif args.command == 'status':
            paths = list((args.work / 'tiles').glob('*/*.json.gz'))
            land = json.loads(census_path(args.work).read_text()) if census_path(args.work).exists() else {}
            print(f'{len(paths)} tiles measured' + (f' of {sum(map(bool, land.values()))} with buildings' if land else '')
                  + f', {sum(path.stat().st_size for path in paths) / 1e6:.1f} MB')
        elif args.command == 'pack':
            pack(args.work, args.output)
        else:
            with Model(args.model) as model:
                left = set(args.ids)
                for name in sorted(model.names - {'model.json'}):
                    for key, entry in model.tile(name.split('/')[1]).items():
                        if key in left:
                            left.discard(key)
                            print(key, tags(entry))
                for key in sorted(left):
                    print(key, 'not in the model')
    except KeyboardInterrupt:
        print('Stopped. Run the same command again to go on.', flush=True)
        stop_now(130)
    except (ValueError, OSError, KeyError) as error:
        parser.exit(1, f'Colours failed: {error}\n')


from store import TO_UTM, TO_WGS84, tile_keys  # noqa: E402 - store reads the model through this module

if __name__ == '__main__':
    main()
