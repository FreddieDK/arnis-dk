import json
import math
import os
from pathlib import Path
import tempfile
import unittest

import numpy as np
import shapely

import colours
import photo_fit

RED, WHITE, YELLOW = (170, 90, 70), (245, 244, 240), (215, 180, 120)


def reading(colour, cells=20, share=80):
    return [*colour, cells, share]


def tile(buildings, key='648_6150'):
    return {'schema': colours.MEASURED_SCHEMA, 'tile': key, 'collection': 'skraafotos2025', 'light': None,
            'buildings': buildings}


class Verdict(unittest.TestCase):
    def test_reads_a_colour_as_the_generator_does(self):
        # The cases of a_measured_facade_colour_keeps_brick_where_the_wall_is_brick in
        # src/danish_buildings.rs.
        for colour, brick, wanted in (
                ((233, 204, 178), True, 'red'), ((233, 204, 178), False, 'paint'),
                ((224, 197, 202), True, 'paint'), ((205, 231, 237), True, 'paint'),
                ((116, 114, 118), True, None), ((193, 172, 174), True, None),
                ((169, 214, 222), True, 'paint'), ((230, 218, 211), True, 'paint'),
                ((104, 111, 112), True, None), ((104, 111, 112), False, 'paint'), (YELLOW, True, 'yellow')):
            self.assertEqual(colours.wall_reading(colour, brick), wanted, (colour, brick))

    def test_the_sides_vote_by_how_much_wall_they_show(self):
        blue_shade = reading((120, 150, 185))
        self.assertEqual(colours.wall_verdict([None, None, reading(WHITE), blue_shade], '1', '120'), ('paint', WHITE))
        # A white porch in the sun does not paint a brick house.
        porch = [None, reading(RED, 40), reading(WHITE, 8), reading(RED, 30)]
        self.assertEqual(colours.wall_verdict(porch, '1', '120'), ('red', RED))
        # A house in a row is its front; one in a garden is all its sides.
        sides = [None, reading(RED), reading(WHITE), None]
        self.assertEqual(colours.wall_verdict(sides, '1', '140'), ('red', RED))
        self.assertEqual(colours.wall_verdict(sides, '1', '120'), ('paint', WHITE))

    def test_shade_does_not_make_a_house_yellow_nor_a_spot_make_it_white(self):
        faint = reading((255, 222, 160), 40)
        self.assertIsNone(colours.wall_verdict([None, faint, None, None], '1', '120'))
        self.assertEqual(colours.wall_verdict([faint, None, None, None], '1', '120')[0], 'yellow')
        self.assertIsNone(colours.wall_verdict([None, reading((75, 58, 55), 44), reading(WHITE, 6), None], '5', '120'))

    def test_a_tint_in_the_shade_paints_no_house(self):
        orange, green, grey = reading((255, 160, 20), 27), reading((135, 145, 115), 30), reading((165, 165, 150), 21)
        self.assertIsNone(colours.wall_verdict([None, orange, None, None], '5', '120'))
        self.assertEqual(colours.wall_verdict([None, green, grey, None], '1', '132'), ('paint', (165, 165, 150)))

    def test_a_pale_wall_with_a_breath_of_red_is_not_red_brick(self):
        self.assertIsNone(colours.wall_verdict([reading((195, 175, 170)), None, None, None], '1', '140'))
        self.assertEqual(colours.wall_verdict([reading((165, 141, 130)), None, None, None], '1', '140')[0], 'red')

    def test_a_hedge_is_no_wall(self):
        self.assertIsNone(colours.wall_verdict([reading((131, 146, 41)), None, None, None], '1', '120'))

    def test_what_is_uncertain_has_no_colour(self):
        self.assertIsNone(colours.wall_verdict(None, '1', '120'))
        self.assertIsNone(colours.wall_verdict([reading(WHITE, cells=3), None, None, reading(RED, share=20)], '1', '120'))
        self.assertIsNone(colours.wall_verdict([reading((40, 60, 30)), None, None, None], '1', '120'))

    def test_the_main_colour_is_one_that_is_there(self):
        cells = np.array([WHITE] * 12 + [RED] * 9 + [(60, 80, 50)] * 5, dtype=np.float32)
        colour, share, _ = colours.main_colour(cells)
        self.assertEqual(tuple(colour), WHITE)
        self.assertEqual(share, 46)

    def test_a_roof_keeps_its_red_and_loses_the_sky(self):
        self.assertEqual(colours.roof_verdict((200, 110, 60)), (200, 110, 60))
        self.assertIsNone(colours.roof_verdict((90, 150, 70)))
        # Slate under a clear sky: all of a tile's cool roofs are blue, so the usual one is grey.
        slate = (74, 91, 122)
        sky = colours.sky_on_roofs([slate] * 20 + [(200, 110, 60)] * 30)
        grey = colours.roof_verdict(slate, sky)
        self.assertLess(max(grey) - min(grey), 6)
        self.assertGreater(colours.roof_verdict((40, 90, 190), sky)[2], grey[2])

    def test_a_roof_in_two_coverings_is_what_most_of_it_is(self):
        def verdict(whole, share, red, rest):
            return colours.roof_verdict([*whole, share, *red, *rest])
        orange, shade, slate = (240, 140, 20), (30, 15, 22), (74, 72, 70)
        self.assertEqual(verdict(orange, 65, orange, shade), orange)
        # A third in the sun and the rest in the shade is a red roof; beside slate it is not.
        self.assertEqual(verdict(shade, 35, orange, shade), orange)
        self.assertLess(max(verdict(orange, 35, orange, slate)), 80)
        self.assertEqual(verdict(orange, 55, orange, slate), orange)

    def test_the_roof_over_a_wall_is_left_out(self):
        def wall(tops):
            rows = math.ceil(max(tops))
            w = {'base': 10.0, 'rows': rows, 'cols': len(tops), 'px_per_m': 2, 'height': max(tops),
                 'tops': np.array(tops), 'tex': np.ones((rows * len(tops) * 4, 3), dtype=np.float32)}
            colours.bare_wall(w, 12.6)
            return (~np.isnan(w['tex'][:, 0])).reshape(rows * 2, -1).sum(axis=0)[::2].tolist()
        # Under the eaves, 2.6 m up, the lowest 1.7 m are wall; a gable goes on to its roof.
        self.assertEqual(wall([3.6] * 6), [3] * 6)
        self.assertEqual(wall([3, 4, 5, 6, 5, 4, 3]), [4, 4, 6, 8, 6, 4, 4])


class ModelFile(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.work = Path(folder.name)

    def model(self, buildings):
        import gzip
        path = colours.measured_path(self.work, '648_6150')
        colours.write_atomic(path, gzip.compress(json.dumps(tile(buildings)).encode()))
        colours.pack(self.work, self.work / 'model.zip', log=lambda *_: None)
        model = colours.Model(self.work / 'model.zip')
        self.addCleanup(model.close)
        return model

    def test_goes_in_and_comes_out(self):
        model = self.model({
            '1026002996': ['1', '120', 140, [reading(RED), None, None, None], [200, 110, 60]],
            '17': ['1', '120', 140, [reading(WHITE), None, None, None], None],
            '18': ['1', '120', 140, None, [90, 90, 90]],
            '19': [None, None, 20, None, None]})
        found = model.tile('648_6150')
        self.assertEqual({key: colours.tags(entry) for key, entry in found.items()}, {
            '1026002996': {'arnis:wall': 'red', 'arnis:roof_colour': '#c86e3c'},
            '17': {'arnis:wall': '#f5f4f0'}, '18': {'arnis:roof_colour': '#5a5a5a'}})
        self.assertEqual(model.tile('0_0'), {})
        self.assertEqual(model.about['counts']['buildings'], 4)
        # A map that only touches the next tile finds a building on the border too.
        self.assertIn('17', model.around(['651_6150']))

    def test_a_grey_tiled_roof_is_black_tile(self):
        grey, red = (None, None, (120, 122, 124)), (None, None, (200, 110, 60))
        self.assertEqual(colours.tags(grey, 'roof_tiles'),
                         {'arnis:roof_colour': '#787a7c', 'roof:material': 'concrete_tiles'})
        self.assertEqual(colours.tags(grey, 'fibercement'), {'arnis:roof_colour': '#787a7c'})
        self.assertEqual(colours.tags(red, 'roof_tiles'), {'arnis:roof_colour': '#c86e3c'})

    def supplement(self, houses):
        elements, node = [], 0
        for number, (x0, y0, x1, y1, own) in enumerate(houses):
            ring = []
            for x, y in ((x0, y0), (x1, y0), (x1, y1), (x0, y1)):
                lon, lat = colours.TO_WGS84.transform(650000 + x, 6151000 + y)
                node += 1
                ring.append(node)
                elements.append({'type': 'node', 'id': node, 'lon': lon, 'lat': lat})
            elements.append({'type': 'way', 'id': 1000 + number, 'nodes': ring + ring[:1],
                             'tags': {'building': 'house', 'arnis:geodanmark_id': str(number), **own}})
        return {'elements': elements, 'arnis_dk': {'attribution': 'x'}}

    def walls(self, houses, buildings):
        supplement = self.supplement(houses)
        with self.model(buildings) as model:
            count = colours.apply(supplement, model, ['648_6150'])
        return count, [e['tags'].get('arnis:wall') for e in supplement['elements'] if e['type'] == 'way']

    def test_an_addition_wears_its_house(self):
        home = {'arnis:address': 'Testvej 7', 'building:levels': '1', 'building:material': 'brick'}
        wing = {'arnis:address': 'Testvej 7', 'building:material': 'brick'}
        measured = {'0': ['1', '120', 100, [reading(WHITE), None, None, None], None],
                    '1': ['1', '930', 20, [reading(RED), None, None, None], None],
                    '2': ['1', '120', 100, [reading(RED), None, None, None], None]}
        count, walls = self.walls([(0, 0, 10, 10, home), (10, 0, 14, 5, wing),
                                   (14.2, 0, 24, 10, {**home, 'arnis:address': 'Testvej 9'})], measured)
        self.assertEqual((count, walls), (3, ['#f5f4f0', '#f5f4f0', 'red']))
        # Of another material it is no part of the same wall.
        _, walls = self.walls([(0, 0, 10, 10, home), (10, 0, 14, 5, {**wing, 'building:material': 'wood'})], measured)
        self.assertEqual(walls, ['#f5f4f0', 'red'])

    def test_one_build_wears_one_wall(self):
        def flat(number, year):
            return {'arnis:address': f'Blokken {number}', 'building:levels': '3', 'building:material': 'brick',
                    'start_date': year}
        measured = {'0': ['1', '140', 200, [reading(RED), None, None, None], None],
                    '1': ['1', '140', 200, [reading(WHITE), None, None, None], None],
                    '2': ['1', '140', 200, [reading(RED), None, None, None], None], '3': ['1', '140', 200, None, None]}

        def row(year):
            return [(20 * i, 0, 20 * i + 20, 10, flat(i, year)) for i in range(4)]
        self.assertEqual(self.walls(row('1955'), measured)[1], ['red'] * 4)
        self.assertEqual(self.walls(row('1850'), measured)[1], ['red', '#f5f4f0', 'red', None])


def fake_tile(work, key, credentials, collection):
    """A tile that fails the first time where its name says so, or takes its process down."""
    mark = Path(work) / f'{key}.tried'
    if not mark.exists():
        mark.touch()
        if key.startswith('dead'):
            os._exit(1)
        if key.startswith('bad'):
            raise ValueError('no answer')
    if key.startswith('always'):
        raise ValueError('never')
    return 7, 0.1


class Run(unittest.TestCase):
    def test_goes_on_where_it_stopped(self):
        with tempfile.TemporaryDirectory() as folder:
            colours.write_atomic(colours.measured_path(folder, '648_6150'), b'x')
            said = []
            self.assertEqual(colours.measure(folder, ['648_6150'], None, log=lambda *a, **_: said.append(a[0])), (0, []))
            self.assertIn('0 of 1 tiles', said[0])

    def test_a_failure_costs_only_its_own_tile(self):
        with tempfile.TemporaryDirectory() as folder:
            quiet = lambda *_, **__: None
            keys = ['a_0', 'dead_0', 'b_0', 'bad_0', 'always_0', 'c_0']
            done, failed = colours.measure(folder, keys, None, log=quiet, workers=1, tile=fake_tile)
            self.assertEqual((done, failed), (5, ['always_0']))

    def test_waits_when_nothing_answers(self):
        with tempfile.TemporaryDirectory() as folder:
            waits = []
            colours.measure(folder, [f'always_{i}' for i in range(4)], None, log=lambda *_, **__: None, workers=1,
                            tile=fake_tile, pause=waits.append)
            self.assertEqual(waits, [colours.PAUSE_S])

    def test_the_census_looks_closer_only_where_there_are_buildings(self):
        house = (648500, 6150500)
        asked = []

        def transport(register, query, variables, key):
            wkt = variables['where']['geometri']['intersects']['wkt']
            asked.append(wkt)
            there = shapely.from_wkt(wkt).contains(shapely.Point(house))
            return {'data': {'GEODKV_Bygning': {'nodes': [{'id_lokalId': '1'}] if there else []}}}
        with tempfile.TemporaryDirectory() as folder:
            quiet = lambda *_, **__: None
            self.assertEqual(colours.census(folder, 'key', transport, log=quiet), ['648_6150'])
            self.assertLess(len(asked), 900)
            first = len(asked)
            # Kept: asked once.
            self.assertEqual(colours.census(folder, 'key', transport, log=quiet), ['648_6150'])
            self.assertEqual(len(asked), first)

    def test_a_lonely_farm_borrows_its_light_and_camera(self):
        import gzip
        with tempfile.TemporaryDirectory() as folder:
            light = {'gain': [2, 2, 2], 'split': 0.1, 'exposure': 1.5, 'chroma': 2.0, 'walls': 80}
            for key, walls in (('651_6150', 3), ('654_6150', 80)):
                doc = {**tile({}, key), 'light': {**light, 'walls': walls}, 'turns': {'2025_83_36_2': [0, 0.002, 0.004]}}
                colours.write_atomic(colours.measured_path(folder, key), gzip.compress(json.dumps(doc).encode()))
            near = colours.Neighbours(folder, '648_6150')
            self.assertEqual(near.light('648_6150')[0], '654_6150')
            self.assertEqual(near.turn('2025_83_36_2'), [0, 0.002, 0.004])
            self.assertIsNone(near.turn('2025_83_36_3'))


class Camera:
    """A camera 2 km up that looks north and 45 degrees down, at a quarter of its size."""
    detail, f, pix, cols, rows, ppo = 4, 123.38, 0.00376, 14144, 10560, [0.0, 0.0]
    project = colours.facades.Photo.project

    def __init__(self):
        s = math.sqrt(0.5)
        self.rotation = np.array([[1, 0, 0], [0, s, s], [0, -s, s]])
        self.centre = np.array([0.0, -2050.0, 2100.0])


class Fit(unittest.TestCase):
    def setUp(self):
        rng = np.random.default_rng(3)
        self.roofs = []
        for x in range(-400, 400, 40):
            for y in range(-300, 300, 40):
                w, d, z, turn = rng.uniform(8, 16), rng.uniform(6, 10), rng.uniform(3, 7), rng.uniform(0, 1.5)
                c, s = math.cos(turn), math.sin(turn)
                ring = np.array([(0, 0), (w, 0), (w, d), (0, d), (0, 0)])
                self.roofs.append(np.column_stack([x + ring @ [c, -s], y + ring @ [s, c], np.full(5, z)]))
        self.rng = rng

    def photo(self, turn):
        """The roofs as the camera, turned by `turn`, really took them."""
        camera = Camera()
        camera.rotation = photo_fit.turned(camera.rotation, turn)
        image = np.full((camera.rows // 4, camera.cols // 4), 90.0)
        for roof in self.roofs:
            c, r = (v / 4 - 0.5 for v in camera.project(*roof.T))
            left, low = int(c.min()), int(r.min())
            cols, rows = np.meshgrid(np.arange(left, int(c.max()) + 2), np.arange(low, int(r.max()) + 2))
            on = shapely.contains_xy(shapely.Polygon(np.column_stack([c, r])), cols, rows)
            image[rows[on], cols[on]] = self.rng.choice([30, 60, 150, 200])
        return np.clip(image + self.rng.normal(0, 8, image.shape), 0, 255)

    def test_finds_how_the_camera_was_turned(self):
        turn = np.array([0.0005, 0.002, 0.005])
        found, peak = photo_fit.fit(Camera(), self.photo(turn), self.roofs)
        self.assertGreater(peak, photo_fit.MIN_PEAK)
        # Within a metre everywhere: a metre is 0.0003 radians.
        given, right = Camera(), Camera()
        given.rotation, right.rotation = (photo_fit.turned(c.rotation, t) for c, t in ((given, found), (right, turn)))
        corners = np.array([[-400, -300, 5], [400, -300, 5], [-400, 300, 5], [400, 300, 5.0]]).T
        off = np.hypot(*(np.array(given.project(*corners)) - np.array(right.project(*corners))))
        self.assertLess(off.max(), 12)

    def test_leaves_a_camera_that_is_right_alone(self):
        found, _ = photo_fit.fit(Camera(), self.photo(np.zeros(3)), self.roofs)
        self.assertEqual(found.tolist(), [0, 0, 0])

    def test_says_nothing_where_the_roofs_are_not_in_the_photo(self):
        noise = self.rng.normal(120, 25, (2640, 3536))
        self.assertIsNone(photo_fit.fit(Camera(), noise, self.roofs))
        self.assertIsNone(photo_fit.fit(Camera(), noise, self.roofs[:1]))


if __name__ == '__main__':
    unittest.main()
