import contextlib
import io
import json
import math
import unittest

import numpy as np

import skraafoto_facades as sf

# A 2025 skråfoto camera looking north over Nyhavn, as the STAC item carries it.
NORTH = {
    'id': 'north', 'assets': {'data': {'href': 'unused'}},
    'properties': {
        'direction': 'north', 'datetime': '2025-04-27T09:32:43Z',
        'pers:interior_orientation': {'focal_length': 123.38, 'pixel_spacing': [0.00376, 0.00376],
                                      'sensor_array_dimensions': [14144.0, 10560.0],
                                      'principal_point_offset': [0.0, 0.0]},
        'pers:perspective_center': [725654.34, 6173983.97, 2202.03],
        'pers:rotation_matrix': [0.9999920401802164, -0.0036980793149057507, -0.0014979270973634626,
                                 0.0036753016326038957, 0.7076321593776156, 0.7065714536920393,
                                 -0.0015529758909038672, -0.7065713348445103, 0.7076401183100975],
    },
}


class TileNodeIds(unittest.TestCase):
    def test_aot1_rounds_half_away_from_zero_at_one_micro_degree(self):
        # 55.6798845 is half way between two micro-degrees; the archive keeps ...885.
        aot1, aot2 = sf.tile_node_ids(55.6798845, 12.5906)
        lat_e7, lon_e7 = 556798850, 125906000
        self.assertEqual(aot1, (1 << 61) | ((lat_e7 + 900_000_000) << 30) | lon_e7)
        self.assertEqual(aot2, (1 << 61) | ((556798845 + 900_000_000) << 30) | lon_e7)

    def test_negative_longitudes_wrap_like_rem_euclid(self):
        # -1e-7 degrees: a tenth of a micro-degree rounds to 0 in AOT1, and wraps to the
        # top of the 30-bit longitude field in AOT2.
        aot1, aot2 = sf.tile_node_ids(0.0, -0.0000001)
        self.assertEqual(aot1 & ((1 << 30) - 1), 0)
        self.assertEqual(aot2 & ((1 << 30) - 1), (1 << 30) - 1)


def square(owner, x, y, w, h, first_node):
    """A building as buildings_from_osm returns it, and its node positions (UTM)."""
    ids = list(range(first_node, first_node + 4))
    pos = dict(zip(ids, [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]))
    return (owner, [ids + ids[:1]]), pos


class Blocks(unittest.TestCase):
    def setUp(self):
        self.utm = {}
        self.base = []
        for building, pos in [square(('way', 1), 0, 0, 30, 10, 100), square(('way', 9), 40, 0, 10, 10, 110)]:
            self.base.append(building)
            self.utm.update(pos)
        self.extra, self.extra_utm = [], {}
        for building, pos in [square(('way', 2), 0, 0, 10, 10, 200), square(('way', 3), 10, 0, 10, 10, 210),
                              square(('way', 4), 20, 0, 10, 10, 220), square(('way', 5), 40, 0, 10, 10, 230),
                              square(('way', 6), 60, 0, 10, 10, 240)]:
            self.extra.append(building)
            self.extra_utm.update(pos)

    def owners(self, buildings):
        return sorted(owner[1] for owner, _ in buildings)

    def test_houses_of_a_block_are_sampled_beside_the_free_ones(self):
        # 2-4 make up block 1; 5 duplicates building 9 alone, so 9 is no block; 6 is free.
        self.assertEqual(self.owners(sf.in_blocks(self.extra, self.extra_utm, self.base, self.utm)), [2, 3, 4])
        self.assertEqual(self.owners(sf.without_overlaps(self.extra, self.extra_utm, self.base, self.utm)), [6])

    def test_a_house_with_its_garage_and_shed_is_no_block(self):
        outbuildings = {('way', 3), ('way', 4)}
        self.assertEqual(sf.in_blocks(self.extra, self.extra_utm, self.base, self.utm, outbuildings), [])


class WallEdges(unittest.TestCase):
    def test_each_id_scheme_names_the_wall_once(self):
        aliases = {1: [11, 21], 2: [12, 21 + 1]}
        edges = sf.wall_edges(1, 2, 7.5, aliases)
        self.assertEqual([(e['node_a'], e['node_b']) for e in edges], [(1, 2), (11, 12), (21, 22)])
        self.assertTrue(all(e['s0'] == 0.0 and e['s1'] == 7.5 for e in edges))

    def test_schemes_that_agree_are_not_repeated(self):
        edges = sf.wall_edges(1, 2, 3.0, {1: [11, 11], 2: [12, 12]})
        self.assertEqual(len(edges), 2)


class Camera(unittest.TestCase):
    def test_a_point_projects_into_the_middle_of_its_photo(self):
        photo = sf.Photo(NORTH)
        col, row = photo.project(np.array([725731.7]), np.array([6176293.5]), np.array([12.0]))
        self.assertAlmostEqual(float(col[0]), 7815.6, delta=1.0)
        self.assertAlmostEqual(float(row[0]), 4381.0, delta=1.0)

    def test_the_side_cameras_principal_point_offset_is_added(self):
        side = json.loads(json.dumps(NORTH))
        side['properties']['pers:interior_orientation']['principal_point_offset'] = [0.0, 6.68]
        a = sf.Photo(NORTH).project(np.array([725731.7]), np.array([6176293.5]), np.array([12.0]))
        b = sf.Photo(side).project(np.array([725731.7]), np.array([6176293.5]), np.array([12.0]))
        self.assertAlmostEqual(float(a[1][0] - b[1][0]), 6.68 / 0.00376, places=3)


class SkippedPhotos(unittest.TestCase):
    """A photo the service will not serve is skipped for the rest of the run, not its building."""

    def setUp(self):
        sf._SKIPPED.clear()
        self.opened = []
        self.real_open = sf.open_photo

        def open_photo(url):
            self.opened.append(url)
            raise OSError('HTTP response code: 404')
        sf.open_photo = open_photo

    def tearDown(self):
        sf.open_photo = self.real_open
        sf._SKIPPED.clear()

    def photo(self, pid):
        item = json.loads(json.dumps(NORTH))
        item['id'] = pid
        item['assets']['data']['href'] = f'https://example.invalid/{pid}.tif'
        return sf.Photo(item)

    def test_a_photo_that_fails_gives_no_view_and_is_not_tried_again(self):
        photo = self.photo('missing')
        bounds = (725725.0, 6176287.0, 725738.0, 6176300.0)
        log = io.StringIO()
        with contextlib.redirect_stdout(log):
            self.assertIsNone(photo.view(bounds, 0.0, 20.0))
            self.assertIsNone(photo.view(bounds, 0.0, 20.0), 'the next building does not wait on it')
        self.assertEqual(len(self.opened), 1)
        self.assertIn('photo missing skipped for the rest of this run: OSError: HTTP response code: 404', log.getvalue())
        self.assertEqual(log.getvalue().count('skipped'), 1, 'logged once')
        self.assertEqual(sf.skipped_photos(), {'missing': 'OSError: HTTP response code: 404'})

    def test_the_index_passes_a_skipped_photo_over_for_the_next_best(self):
        index = sf.PhotoIndex.__new__(sf.PhotoIndex)
        bad, good = self.photo('bad'), self.photo('good')
        index.by_direction = {'north': [bad, good]}
        self.assertIs(index.best('north', 725731.7, 6176293.5, 12.0), bad)
        with contextlib.redirect_stdout(io.StringIO()):
            sf.skip_photo(bad, OSError('HTTP response code: 404'))
        self.assertIs(index.best('north', 725731.7, 6176293.5, 12.0), good)


class Colour(unittest.TestCase):
    def test_oklab_round_trip(self):
        rgb = np.array([[200, 170, 90], [128, 128, 128], [255, 255, 255], [150, 60, 40]], dtype=np.float32)
        np.testing.assert_allclose(sf.srgb_from_oklab(sf.oklab_from_srgb(rgb)), rgb, atol=0.5)

    def test_chroma_restore_keeps_greys_grey(self):
        grey = sf.restore_chroma(np.array([[150, 150, 150]], dtype=np.float32))[0]
        self.assertLess(float(np.ptp(grey)), 1.5)
        ochre = sf.restore_chroma(np.array([[188, 154, 129]], dtype=np.float32))[0]
        self.assertGreater(float(ochre[0] - ochre[2]), 188 - 129)

    def test_shadow_gain_is_the_ratio_of_sunlit_to_shaded_medians(self):
        sun = np.full((18000, 3), 200.0, dtype=np.float32)
        shade = np.full((18000, 3), 100.0, dtype=np.float32)
        tex = np.concatenate([sun, shade])
        lit = np.r_[np.ones(18000, bool), np.zeros(18000, bool)]
        gain, n_sun, n_shade = sf.shadow_gain([{'tex': tex, 'lit': lit}])
        expected = sf.to_linear(np.array([200.0]))[0] / sf.to_linear(np.array([100.0]))[0]
        np.testing.assert_allclose(gain, [expected] * 3, rtol=1e-5)
        self.assertEqual((n_sun, n_shade), (6000, 6000))

    def test_a_shadow_gain_above_the_cap_keeps_the_ratio_of_its_channels(self):
        # Deep shade, bluer than the sun: red measures 9 times darker, blue 6 times.
        sun = sf.to_srgb(np.full((18000, 3), 0.72, dtype=np.float32))
        shade = sf.to_srgb(np.tile(np.array([0.08, 0.09, 0.12], dtype=np.float32), (18000, 1)))
        lit = np.r_[np.ones(18000, bool), np.zeros(18000, bool)]
        gain, _, _ = sf.shadow_gain([{'tex': np.concatenate([sun, shade]), 'lit': lit}])
        np.testing.assert_allclose(gain, [6.0, 6.0 * 8 / 9, 6.0 * 6 / 9], rtol=1e-3)

    def test_too_few_pixels_on_either_side_leave_the_colours_alone(self):
        tex = np.full((300, 3), 120.0, dtype=np.float32)
        gain, _, _ = sf.shadow_gain([{'tex': tex, 'lit': np.r_[np.ones(150, bool), np.zeros(150, bool)]}])
        np.testing.assert_array_equal(gain, [1.0, 1.0, 1.0])

    def test_no_walls_at_all_leave_the_colours_alone(self):
        gain, n_sun, n_shade = sf.shadow_gain([])
        np.testing.assert_array_equal(gain, [1.0, 1.0, 1.0])
        self.assertEqual((n_sun, n_shade), (0, 0))

    def wall(self, rgb, lit, direct=0.0):
        """A wall of one metre by one in a single colour: sunlit with the sun `direct` on it,
        or what the surface model calls shaded."""
        n = sf.TEX_PX_PER_M * sf.TEX_PX_PER_M
        return {'rows': 1, 'cols': 1, 'tex': np.tile(np.array(rgb, dtype=np.float32), (n, 1)),
                'lit': np.full(n, lit), 'direct': np.full(n, direct if lit else 0.0, dtype=np.float32)}

    def test_a_wall_the_sun_stands_square_on_is_brought_down_to_a_grazed_one(self):
        brick = [226.0, 150.0, 120.0]
        grazed = sf.even_sun(self.wall(brick, True, sf.SUN_REF))[0]
        square = sf.even_sun(self.wall(brick, True, 0.9))[0]
        np.testing.assert_allclose(grazed, brick)
        expected = sf.to_srgb(sf.to_linear(np.array(brick)) * (sf.AMBIENT + sf.SUN_REF) / (sf.AMBIENT + 0.9))
        np.testing.assert_allclose(square, expected, atol=0.01)
        # Darker, and the same colour: the channels keep their ratio in linear light.
        self.assertLess(square[0], 180)
        np.testing.assert_allclose(sf.to_linear(square) / sf.to_linear(np.array(brick)), [0.7 / 1.3] * 3, rtol=1e-3)
        # A wall sampled before the sun on it was kept is left as it is.
        old = {'tex': np.array([brick], dtype=np.float32), 'lit': np.array([True])}
        np.testing.assert_allclose(sf.even_sun(old)[0], brick)

    def test_a_bright_wall_the_model_calls_shaded_is_not_lifted(self):
        gain = np.array([6.0, 5.5, 4.0], dtype=np.float32)
        # Halfway between shade at 0.05 and sun at 0.30, in linear light.
        split = float(np.sqrt(0.05 * 0.30))
        in_shade = sf.to_srgb(np.array([0.05, 0.04, 0.05], dtype=np.float32)).tolist()
        in_sun = sf.to_srgb(np.array([0.34, 0.20, 0.15], dtype=np.float32)).tolist()
        lifted, _ = sf.finish_wall(self.wall(in_shade, False), sf.Light(gain, split))
        left, _ = sf.finish_wall(self.wall(in_sun, False), sf.Light(gain, split))
        self.assertGreater(int(lifted[0, 0, 0]), 2 * in_shade[0])
        # Chroma is given back to both; the bright one is no brighter than it was.
        expected = sf.restore_chroma(np.array([in_sun], dtype=np.float32))[0]
        np.testing.assert_allclose(left[0, 0, :3], expected, atol=1.0)
        self.assertLess(int(left[0, 0, :3].min()), 200, 'lifted six times it would be white')

    def test_a_lifted_pixel_past_full_brightness_keeps_its_colour(self):
        gain = np.array([6.0, 6.0, 6.0], dtype=np.float32)
        red = sf.to_srgb(np.array([0.30, 0.10, 0.08], dtype=np.float32)).tolist()
        cells, _ = sf.finish_wall(self.wall(red, False), gain)
        r, g, b = (int(v) for v in cells[0, 0, :3])
        self.assertEqual(r, 255)
        self.assertLess(g, 190)
        self.assertLess(b, 170)

    def test_the_gain_is_measured_on_walls_with_the_sun_evened_out(self):
        n = 18000
        tex = np.concatenate([np.full((n, 3), 200.0, dtype=np.float32), np.full((n, 3), 80.0, dtype=np.float32)])
        lit = np.r_[np.ones(n, bool), np.zeros(n, bool)]
        square = {'tex': tex, 'lit': lit, 'direct': np.r_[np.full(n, 0.9), np.zeros(n)].astype(np.float32)}
        light, _, _ = sf.light_of([square])
        sun = sf.to_linear(np.array([200.0]))[0] * (sf.AMBIENT + sf.SUN_REF) / (sf.AMBIENT + 0.9)
        shade = sf.to_linear(np.array([80.0]))[0]
        np.testing.assert_allclose(light.gain, [sun / shade] * 3, rtol=1e-4)
        self.assertAlmostEqual(light.split, float(np.sqrt(sun * shade)), places=4)
        empty, _, _ = sf.light_of([])
        self.assertEqual((empty.split, empty.exposure, empty.chroma), (None, 1.0, sf.CHROMA_GAIN))

    def test_a_white_wall_in_the_sun_stays_white(self):
        # At the top of the range a pixel is at least that bright; washed-out brick, a
        # little under it, comes down.
        white = sf.even_sun(self.wall([252.0, 252.0, 250.0], True, 0.9))[0]
        washed = sf.even_sun(self.wall([226.0, 214.0, 208.0], True, 0.9))[0]
        self.assertGreater(white.min(), 235)
        self.assertLess(washed.max(), 185)

    def test_a_dark_flight_is_brought_up_until_its_white_walls_are_white(self):
        n = sf.TEX_PX_PER_M * sf.TEX_PX_PER_M * 8

        def town(exposed):
            # Forty walls from dark brick to white, as the flight exposed them.
            walls = []
            for i in range(40):
                albedo = 0.12 + 0.02 * i
                rgb = sf.to_srgb(np.clip(np.array([albedo, albedo * 0.8, albedo * 0.7]) * exposed, 0, 1))
                walls.append({'tex': np.tile(rgb, (n, 1)).astype(np.float32), 'lit': np.ones(n, bool),
                              'direct': np.full(n, sf.SUN_REF, dtype=np.float32)})
            return sf.light_of(walls)[0]

        bright, dark = town(1.6), town(0.6)
        self.assertEqual(bright.exposure, 1.0, 'a flight that reaches white is left alone')
        self.assertGreater(dark.exposure, 1.5)
        self.assertLessEqual(dark.exposure, sf.MAX_EXPOSURE)
        brick = sf.to_srgb(np.array([0.2, 0.1, 0.08]) * 0.6).tolist()
        up = sf.even_sun(self.wall(brick, True, sf.SUN_REF), dark.exposure)[0]
        np.testing.assert_allclose(sf.to_linear(up), np.array([0.2, 0.1, 0.08]) * 0.6 * dark.exposure, rtol=2e-2)

    def test_hazy_air_gets_more_of_its_colour_back(self):
        n = sf.TEX_PX_PER_M * sf.TEX_PX_PER_M * 8

        def town(chroma_scale):
            walls = []
            for i in range(40):
                # Brick and render in the sun, and a few white walls at the top of the range.
                tone = [252.0, 252.0, 252.0] if i >= 36 else [205.0, 155.0 + i, 150.0]
                lab = sf.oklab_from_srgb(np.array([tone], dtype=np.float32))
                lab[:, 1:] *= chroma_scale
                rgb = sf.srgb_from_oklab(lab)[0]
                walls.append({'tex': np.tile(rgb, (n, 1)).astype(np.float32), 'lit': np.ones(n, bool),
                              'direct': np.full(n, sf.SUN_REF, dtype=np.float32)})
            return sf.light_of(walls)[0]

        clear, hazy = town(1.0), town(0.6)
        self.assertGreater(hazy.chroma, clear.chroma)
        self.assertLessEqual(hazy.chroma, sf.CHROMA_GAIN * sf.CHROMA_RANGE[1] + 1e-6)
        self.assertGreaterEqual(clear.chroma, sf.CHROMA_GAIN * sf.CHROMA_RANGE[0] - 1e-6)


class StreetColour(unittest.TestCase):
    """A building's colour comes from its street walls, and of those from the sunlit part."""

    @staticmethod
    def cells(rgb, n):
        return np.tile(np.array(list(rgb) + [sf.CLASS_ALPHA['wall']], dtype=np.uint8), (n, 1))

    def test_the_street_front_decides_over_the_courtyard(self):
        brick, render = (160, 90, 70), (250, 250, 245)
        walls = [(self.cells(brick, 20), np.ones(20, bool), True),
                 (self.cells(render, 60), np.ones(60, bool), False)]
        self.assertEqual(sf.building_colour(walls), {'rgb': list(brick), 'walls': 'street', 'light': 'sun'})
        # With too little of the street seen, every wall counts.
        walls[0] = (self.cells(brick, 4), np.ones(4, bool), True)
        self.assertEqual(sf.building_colour(walls)['walls'], 'all')

    def test_the_sunlit_part_decides_where_there_is_enough_of_it(self):
        lit = np.r_[np.ones(10, bool), np.zeros(30, bool)]
        wall = np.concatenate([self.cells((240, 230, 210), 10), self.cells((120, 140, 170), 30)])
        self.assertEqual(sf.building_colour([(wall, lit, True)]),
                         {'rgb': [240, 230, 210], 'walls': 'street', 'light': 'sun'})
        few = np.r_[np.ones(5, bool), np.zeros(35, bool)]
        self.assertEqual(sf.building_colour([(wall, few, True)])['light'], 'shade')

    def test_windows_and_unseen_walls_give_no_colour(self):
        window = np.tile(np.array([20, 20, 20, sf.CLASS_ALPHA['window']], dtype=np.uint8), (9, 1))
        self.assertIsNone(sf.building_colour([(window, np.ones(9, bool), True)]))
        self.assertIsNone(sf.building_colour([]))

    def test_a_wall_faces_the_street_when_nothing_stands_between(self):
        from shapely.geometry import LineString, box
        road = LineString([(-50, 20), (50, 20)])
        across = box(-50, 30, 50, 40)
        house = box(-5, 0, 5, 10)
        streets = sf.Streets([road], [house, across])
        # The front faces north onto the road 10 m away; the back faces south onto nothing.
        self.assertTrue(streets.faces((-5, 10), (5, 10), (0.0, 1.0)))
        self.assertFalse(streets.faces((5, 0), (-5, 0), (0.0, -1.0)))
        # A house between the wall and the road hides it.
        streets = sf.Streets([road], [house, box(-10, 13, 10, 17)])
        self.assertFalse(streets.faces((-5, 10), (5, 10), (0.0, 1.0)))
        self.assertFalse(sf.Streets([], [house]).faces((-5, 10), (5, 10), (0.0, 1.0)))
        # The same house drawn a metre out by the other source does not hide its street.
        twin = box(-5, 0, 5, 11)
        self.assertTrue(sf.Streets([road], [house, twin]).faces((-5, 10), (5, 10), (0.0, 1.0)))

    def test_only_streets_count_as_streets(self):
        osm = {'elements': [
            {'type': 'node', 'id': 1, 'lat': 55.40, 'lon': 11.35}, {'type': 'node', 'id': 2, 'lat': 55.40, 'lon': 11.351},
            {'type': 'way', 'id': 10, 'nodes': [1, 2], 'tags': {'highway': 'residential'}},
            {'type': 'way', 'id': 11, 'nodes': [1, 2], 'tags': {'highway': 'service'}},
            {'type': 'way', 'id': 12, 'nodes': [1, 2], 'tags': {'highway': 'pedestrian'}},
            {'type': 'way', 'id': 13, 'nodes': [1, 2], 'tags': {'building': 'yes'}},
        ]}
        self.assertEqual(len(sf.roads_from_osm(osm)), 2)


class Sun(unittest.TestCase):
    def test_late_morning_in_copenhagen_in_april(self):
        s = sf.sun_direction('2025-04-27T09:32:43Z', 55.68, 12.59)
        azimuth = math.degrees(math.atan2(s[0], s[1])) % 360
        elevation = math.degrees(math.asin(s[2]))
        self.assertAlmostEqual(azimuth, 147, delta=2)
        self.assertAlmostEqual(elevation, 44, delta=2)


if __name__ == '__main__':
    unittest.main()
