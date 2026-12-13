import unittest

import numpy as np
from shapely.geometry import box

import eaves


def outline(x0, y0, x1, y1, z):
    """A rectangular POLYGON Z as GeoDanmark sends it, its corners at `z`."""
    ring = [(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)]
    return 'POLYGON Z((' + ', '.join(f'{x} {y} {z}' for x, y in ring) + '))'


def row(wkt, ident='geo-1'):
    return {'id_lokalId': ident, 'geometri': wkt}


class Heights:
    """Ground at 50 m; over it whatever `roof` says of each point."""

    def __init__(self, roof):
        self.roof = roof

    def sample_terrain(self, xs, ys):
        return np.full(np.asarray(xs).size, 50.0, dtype=np.float32)

    def sample(self, xs, ys):
        return np.asarray(self.roof(np.asarray(xs, dtype=float), np.asarray(ys, dtype=float)), dtype=np.float32)


# A house of 12 by 8 m with its eaves 3 m over the ground.
HOUSE = row(outline(0, 0, 12, 8, 53.0))


def gabled(xs, ys):
    """A saddle roof: 3 m at the eaves, 6.5 m at the ridge along the middle."""
    return 3.0 + 3.5 * (1 - np.abs(ys - 4) / 4)


class EaveTests(unittest.TestCase):
    def tags(self, roof, house=HOUSE, towers=()):
        measured = eaves.measure([house], Heights(roof), towers)
        return eaves.tags(measured['geo-1'])

    def test_a_pitched_roof_gives_its_eaves_and_its_rise(self):
        tags = self.tags(gabled)
        self.assertEqual(tags[eaves.TAG], '3.0')
        self.assertNotIn('roof:shape', tags, 'the shape stays the generator\'s choice')
        # The ridge stands 3.5 m over the eaves; the top is read just under it.
        self.assertAlmostEqual(float(tags['roof:height']), 3.3, delta=0.3)

    def test_a_flat_roof_is_flat_whatever_stands_on_it(self):
        self.assertEqual(self.tags(lambda xs, ys: np.full(xs.shape, 3.2)), {eaves.TAG: '3.0', 'roof:shape': 'flat'})
        # A lift housing over a tenth of the roof is its top, and the roof is still flat.
        penthouse = self.tags(lambda xs, ys: np.where(xs > 10.5, 6.0, 3.1))
        self.assertEqual(penthouse, {eaves.TAG: '3.0', 'roof:shape': 'flat'})

    def test_what_was_not_measured_at_the_roof_says_nothing(self):
        # A house built after the scan: the model sees the ground where the roof should be.
        self.assertEqual(self.tags(lambda xs, ys: np.full(xs.shape, 0.2)), {})
        # No heights at all, and an outline too small to be more than a shed.
        self.assertEqual(eaves.measure([row('POLYGON ((0 0, 12 0, 12 8, 0 0))')], Heights(gabled)), {})
        self.assertEqual(eaves.measure([row(outline(0, 0, 3, 3, 53.0))], Heights(gabled)), {})

    def test_a_roof_speaks_for_itself_where_the_corners_do_not(self):
        # Corners at the ground, under a saddle roof of 3 to 6.5 m.
        tags = self.tags(gabled, row(outline(0, 0, 12, 8, 50.3)))
        self.assertAlmostEqual(float(tags[eaves.TAG]), 3.5, delta=0.6)
        self.assertAlmostEqual(float(tags[eaves.TAG]) + float(tags['roof:height']), 6.3, delta=0.3)
        # Bredgade 1, Thyborøn: low but for a corner, whatever the register counts.
        self.assertEqual(eaves.tags({'eave': 3.0, 'top': 11.0, 'middle': 3.3, 'low': 3.0, 'upper': 3.6}, None, '4'),
                         {eaves.TAG: '3.3', 'roof:shape': 'flat'})
        # Bohrsgade 2, Copenhagen: a tower on its base stands at its storeys.
        self.assertEqual(eaves.tags({'eave': 31.8, 'top': 100.4, 'middle': 33.0, 'low': 29.2, 'upper': 33.8}, None, '30'), {})

    def test_a_tiled_roof_that_climbs_is_pitched(self):
        # Slagelse Bibliotek: wings with their eaves at several heights.
        library = {'eave': 7.9, 'top': 11.7, 'middle': 8.1, 'low': 4.5, 'upper': 9.5}
        self.assertEqual(eaves.tags(library, 'roof_tiles', '2', '1984'), {eaves.TAG: '7.9', 'roof:height': '3.8'})
        # Tar paper at two heights is two flat roofs, and so is a modern block's "tile".
        for material, levels, built in (('tar_paper', '2', '1984'), ('roof_tiles', '3', '2012')):
            self.assertEqual(eaves.tags(library, material, levels, built), {eaves.TAG: '7.9', 'roof:shape': 'flat'})

    def test_a_steep_roof_is_not_flat_for_its_corners(self):
        # Sankt Mortens Kirke, Randers: corners at the ground.
        church = {'eave': 0.0, 'top': 28.5, 'middle': 17.6, 'low': 10.9, 'upper': 20.7}
        self.assertEqual(eaves.tags(church, None, '1', '1530'),
                         {eaves.TAG: '10.3', 'roof:shape': 'hipped', 'roof:height': '18.2'})
        # Under tar paper it is flat roofs at several heights.
        self.assertEqual(eaves.tags(church, 'tar_paper', '1', '1960'), {eaves.TAG: '17.6', 'roof:shape': 'flat'})
        # A small building under a tree or against a tall neighbour gets no spire.
        shed = {'eave': 0.5, 'top': 15.3, 'middle': 3.0, 'low': 2.6, 'upper': 8.9}
        self.assertEqual(eaves.tags(shed, None), {eaves.TAG: '3.0', 'roof:shape': 'flat'})

    def test_a_sliver_of_a_taller_neighbour_is_not_the_ridge(self):
        # Danmarksgade 21A, Fredericia.
        shop = {'eave': 6.0, 'top': 18.4, 'middle': 7.5, 'low': 2.9, 'upper': 8.2}
        self.assertEqual(eaves.tags(shop, 'fibercement', '2'), {eaves.TAG: '6.0', 'roof:height': '3.1'})
        # Saddle and hipped roofs keep the ridge they were measured with.
        for upper in (8.3, 7.0):
            steep = {'eave': 4.0, 'top': 9.5, 'middle': 6.5, 'low': 4.2, 'upper': upper}
            self.assertEqual(eaves.tags(steep, 'roof_tiles', '1'), {eaves.TAG: '4.0', 'roof:height': '5.5'})

    def test_corners_shared_with_a_taller_neighbour_are_not_the_eaves(self):
        # A low house against a tall one: two of its corners at its own eaves, 3 m, and
        # the rest at the neighbour's, 9 m.
        ring = [(0, 0, 53.0), (12, 0, 53.0), (12, 8, 59.0), (8, 8, 59.0), (4, 8, 59.0), (0, 8, 59.0), (0, 0, 53.0)]
        low_house = row('POLYGON Z((' + ', '.join(f'{x} {y} {z}' for x, y, z in ring) + '))')
        measured = eaves.measure([low_house], Heights(gabled))['geo-1']
        self.assertEqual(measured['eave'], 9.0)
        # Under tiles the roof decides: its low end is read at 4.1 m, a metre inside the outline.
        tags = eaves.tags(measured, 'roof_tiles')
        self.assertAlmostEqual(float(tags[eaves.TAG]), 3.0, delta=0.6)
        self.assertAlmostEqual(float(tags[eaves.TAG]) + float(tags['roof:height']), 6.4, delta=0.3)
        # Tar paper lies flat, so a roof at several heights under it is not a slope.
        flat = eaves.tags(measured, 'tar_paper')
        self.assertAlmostEqual(float(flat[eaves.TAG]), 3.5, delta=0.6)
        # A garage against the same neighbour: its flat roof at 2.6 m is its height.
        garage = eaves.measure([low_house], Heights(lambda xs, ys: np.full(xs.shape, 2.6)))['geo-1']
        self.assertEqual(eaves.tags(garage), {eaves.TAG: '2.6', 'roof:shape': 'flat'})
        # A measurement kept from before the low end was stored reads off the roof too.
        self.assertEqual(eaves.tags({'eave': 9.0, 'top': 6.4, 'middle': 4.7}, 'roof_tiles'),
                         {eaves.TAG: '3.0', 'roof:height': '3.4'})
        # One or two storeys fit under so low an eave; four do not, and the roof decides.
        for levels in (None, '1', '2'):
            self.assertAlmostEqual(float(eaves.tags(measured, 'roof_tiles', levels)[eaves.TAG]), 3.0, delta=0.6)
        self.assertEqual(eaves.tags(measured, 'roof_tiles', '4'), eaves.roof_itself(measured))

    def test_a_building_of_two_heights_stands_at_the_height_most_of_it_has(self):
        # Shops of 3.5 m along the front, flats of 13 m over the back, under tar paper.
        # Measured as one it had walls of 3.5 m under a roof that rose to 13.
        corners = [(0, 0, 53.5), (20, 0, 53.5), (20, 6, 53.5), (20, 14, 63.0), (0, 14, 63.0), (0, 6, 53.5)]
        shops = row('POLYGON Z((' + ', '.join(f'{x} {y} {z}' for x, y, z in corners + corners[:1]) + '))')
        flats = eaves.measure([shops], Heights(lambda xs, ys: np.where(ys > 6, 13.0, 3.6)))['geo-1']
        self.assertTrue(flats['two_heights'])
        self.assertEqual(eaves.tags(flats, 'tar_paper'), {eaves.TAG: '13.0', 'roof:shape': 'flat'})
        # With the flats over a little more than a quarter of it, the shops are most of it.
        mostly_shops = eaves.measure([shops], Heights(lambda xs, ys: np.where(ys > 10, 13.0, 3.6)))['geo-1']
        self.assertEqual(eaves.tags(mostly_shops, 'tar_paper'), {eaves.TAG: '3.5', 'roof:shape': 'flat'})

    def test_a_high_front_over_a_hall_stands_as_a_part_of_its_own(self):
        # A hall of shops 40 by 40 m at 7 m, and along its south side a front 40 by 5 m
        # (an eighth of it) with its eaves at 14 m and a roof to 18 m: Nytorv 9A, Slagelse.
        corners = [(0, 0, 64.0), (20, 0, 64.0), (40, 0, 64.0), (40, 5, 64.0), (40, 40, 57.0),
                   (0, 40, 57.0), (0, 5, 64.0)]
        hall = row('POLYGON Z((' + ', '.join(f'{x} {y} {z}' for x, y, z in corners + corners[:1]) + '))')
        model = Heights(lambda xs, ys: np.where(ys < 5, 14.0 + 6.0 * (ys / 5), 7.0))
        measured = eaves.measure([hall], model)['geo-1']
        part = measured['high_part']
        self.assertEqual(part['eave'], 14.0)
        self.assertGreater(part['top'], 17.0)
        xs, ys = zip(*part['ring'])
        self.assertLess(max(ys), 7.0, 'the front only')
        self.assertGreater(max(xs) - min(xs), 38.0)
        # The hall is measured without it: flat at its own eaves.
        self.assertEqual(eaves.tags(measured), {eaves.TAG: '7.0', 'roof:shape': 'flat'})
        tags = eaves.high_part_tags('retail', 'geo-1', part)
        self.assertEqual(tags['building:part'], 'retail')
        self.assertEqual(tags['roof:shape'], 'mansard')
        self.assertEqual(tags['height'], f"{part['top']:.1f}")
        # A roof of 4 m holds no storey: a saddle roof.
        self.assertEqual(eaves.high_part_tags('retail', 'geo-1', {**part, 'top': 18.0})['roof:shape'], 'gabled')
        # Vents on a flat roof are no ridge: the wing of Zealand, Slagelse.
        wing = {'eave': 11.2, 'top': 13.6, 'higher': True}
        self.assertEqual(eaves.high_part_tags('yes', 'geo-2', wing, 'built_up'),
                         {'building:part': 'yes', eaves.HIGH_TAG: 'geo-2', 'roof:shape': 'flat', 'height': '11.2',
                          'roof:material': 'built_up'})
        for material in ('roof_tiles', 'metal'):
            self.assertEqual(eaves.high_part_tags('yes', 'geo-2', wing, material)['roof:shape'], 'gabled')
        # A tall saddle roof's ridge has no corners up there, and is no part.
        barn = row(outline(0, 0, 40, 16, 54.0))
        ridge = eaves.measure([barn], Heights(lambda xs, ys: 4.0 + 10.0 * (1 - np.abs(ys - 8) / 8)))['geo-1']
        self.assertNotIn('high_part', ridge)

    def test_a_low_wing_of_a_tall_building_stands_as_a_part_of_its_own(self):
        # A town hall 40 by 30 m at 15 m with a wing of 12 by 8 m at 5 m in its corner,
        # under a tenth of it: Slagelse Rådhus. The wing stood 15 m tall.
        corners = [(0, 0, 55.0), (12, 0, 55.0), (12, 8, 65.0), (40, 8, 65.0), (40, 30, 65.0),
                   (0, 30, 65.0), (0, 8, 55.0)]
        hall = row('POLYGON Z((' + ', '.join(f'{x} {y} {z}' for x, y, z in corners + corners[:1]) + '))')
        # The model climbs the hall's wall along the wing's edge.
        def model_of(xs, ys):
            wing = (xs < 12) & (ys < 8)
            step = wing & ((xs > 10.5) | (ys > 6.5))
            return np.where(step, 10.0, np.where(wing, 5.2, 15.5))
        model = Heights(model_of)
        measured = eaves.measure([hall], model)['geo-1']
        part = measured['high_part']
        self.assertFalse(part['higher'])
        self.assertEqual(part['eave'], 5.0)
        xs, ys = zip(*part['ring'])
        # The wing only, give or take a cell's width where its edge meets the outline.
        self.assertLess(max(xs), 13.5)
        self.assertLess(max(ys), 9.5)
        # The hall keeps its own eaves and roof, and holds its five storeys.
        self.assertEqual(eaves.tags(measured, 'roof_tiles', '5'), {eaves.TAG: '15.0', 'roof:shape': 'flat'})
        tags = eaves.high_part_tags('office', 'geo-1', part)
        self.assertEqual((tags['roof:shape'], tags['height']), ('flat', '5.0'), 'not the wall beside it')
        # The lower half of a building of two heights is a part the same way.
        corners = [(0, 0, 53.5), (20, 0, 53.5), (20, 6, 53.5), (20, 14, 63.0), (0, 14, 63.0), (0, 6, 53.5)]
        shops = row('POLYGON Z((' + ', '.join(f'{x} {y} {z}' for x, y, z in corners + corners[:1]) + '))')
        flats = eaves.measure([shops], Heights(lambda xs, ys: np.where(ys > 6, 13.0, 3.6)))['geo-1']
        self.assertEqual((flats['high_part']['eave'], flats['high_part']['higher']), (3.5, False))

    def test_eaves_that_cannot_hold_the_storeys_give_way_to_the_roof(self):
        # Three storeys in the register, and nothing over 3.2 m on the laser.
        low = {'eave': 2.8, 'top': 3.2, 'middle': 3.0, 'low': 2.9, 'upper': 3.1}
        self.assertEqual(eaves.tags(low, 'roof_tiles', '3', '1905'), {eaves.TAG: '3.0', 'roof:shape': 'flat'})
        # Ryesgade 10, Aarhus: a street front that holds them, with more back building than front.
        front = {'eave': 5.0, 'top': 13.2, 'middle': 4.5, 'low': 1.2, 'upper': 10.9}
        self.assertEqual(eaves.tags(front, 'roof_tiles', '3', '1874'), {})
        # Ryesgade 8: its corners are low, and most of its roof stands at 13.7 m.
        whole = {'eave': 4.5, 'top': 15.0, 'middle': 13.7, 'low': 11.6, 'upper': 14.2}
        self.assertEqual(eaves.tags(whole, 'roof_tiles', '3', '1880'), {eaves.TAG: '12.4', 'roof:height': '2.6'})
        # Built since the scan, it is the laser that is out of date.
        self.assertEqual(eaves.tags(low, 'roof_tiles', '3', '2019-01-01'), {})
        # A house of one or two storeys read a little low stays as measured.
        for levels in ('1', '2'):
            self.assertEqual(eaves.tags(low, 'roof_tiles', levels), {eaves.TAG: '2.8', 'roof:shape': 'flat'})
        # Under a flat roof every storey counts; under a pitched one the top may lie in the roof.
        flat = {'eave': 6.0, 'top': 6.3, 'middle': 6.1, 'low': 6.0, 'upper': 6.2}
        self.assertEqual(eaves.tags(flat, None, '3'), {eaves.TAG: '6.1', 'roof:shape': 'flat'})
        self.assertEqual(eaves.tags(flat, None, '2'), {eaves.TAG: '6.0', 'roof:shape': 'flat'})
        pitched = {'eave': 5.2, 'top': 10.0, 'middle': 8.0, 'low': 6.0, 'upper': 9.0}
        self.assertIn(eaves.TAG, eaves.tags(pitched, 'tar_paper', '3'))
        self.assertEqual(eaves.tags(pitched, 'tar_paper', '4'), {eaves.TAG: '6.0', 'roof:height': '4.0'})
        # Without a count, the measurement stands.
        self.assertEqual(eaves.tags(low, 'roof_tiles'), {eaves.TAG: '2.8', 'roof:shape': 'flat'})

    def test_a_low_porch_or_a_high_chimney_is_no_second_height(self):
        # Corners at two heights, but the model shows the higher one over a sliver only.
        ring = [(0, 0, 53.5), (20, 0, 53.5), (20, 14, 63.0), (0, 14, 63.0), (0, 0, 53.5)]
        house = row('POLYGON Z((' + ', '.join(f'{x} {y} {z}' for x, y, z in ring) + '))')
        sliver = eaves.measure([house], Heights(lambda xs, ys: np.where(ys > 12.5, 13.0, 6.0)))['geo-1']
        self.assertNotIn('two_heights', sliver)
        # A gabled house: its corners at one height.
        self.assertNotIn('two_heights', eaves.measure([HOUSE], Heights(gabled))['geo-1'])

    def test_a_tower_is_not_its_churchs_roof(self):
        church = row(outline(0, 0, 30, 12, 58.0))

        def roof(xs, ys):
            nave = 8.0 + 5.0 * (1 - np.abs(ys - 6) / 6)
            return np.where(xs < 8, 30.0, nave)

        with_tower = eaves.measure([church], Heights(roof))['geo-1']
        without = eaves.measure([church], Heights(roof), [box(0, 0, 8, 12)])['geo-1']
        self.assertEqual(with_tower['top'], 30.0)
        self.assertTrue(12.0 <= without['top'] <= 13.0, without)
        self.assertEqual(without['eave'], 8.0)

    def test_measurements_join_the_supplement_where_nothing_is_mapped(self):
        def house(ident, **tags):
            return {'type': 'way', 'id': 1, 'nodes': [], 'tags': {'building': 'house', 'arnis:geodanmark_id': ident, **tags}}

        supplement = {'arnis_dk': {'counts': {}}, 'elements': [
            house('geo-1'), house('geo-2', height='9'), house('geo-3'), {'type': 'node', 'id': 2, 'lat': 0, 'lon': 0}]}
        measured = {'geo-1': {'eave': 3.0, 'top': 6.4, 'middle': 4.7}, 'geo-2': {'eave': 3.0, 'top': 6.4, 'middle': 4.7}}
        self.assertEqual(eaves.apply(supplement, measured), 1)
        first, second, third = (e['tags'] for e in supplement['elements'][:3])
        self.assertEqual((first[eaves.TAG], first['roof:height']), ('3.0', '3.4'))
        self.assertNotIn(eaves.TAG, second, 'a mapped height stays as mapped')
        self.assertNotIn(eaves.TAG, third)
        self.assertEqual(supplement['arnis_dk']['counts']['measured_heights'], 1)
        self.assertEqual(eaves.add(supplement, [], None), 0, 'no height model, no measurement')

    def test_a_high_part_tells_the_whole_roof_for_a_church(self):
        # Sankt Mikkels Kirke, Slagelse: eaves at 7.3 m, the top of its middle at 18.4.
        ring = [[0, 0], [8, 0], [8, 20], [0, 20]]
        measured = {'eave': 7.3, 'top': 15.1, 'middle': 10.4, 'low': 7.1, 'upper': 11.5,
                    'high_part': {'ring': ring, 'eave': 14.7, 'top': 18.4, 'higher': True, 'host_flat': True}}
        supplement = {'arnis_dk': {'counts': {}}, 'elements': [
            {'type': 'way', 'id': 1, 'nodes': [], 'tags': {'building': 'yes', 'arnis:geodanmark_id': '77', 'roof:material': 'metal'}}]}
        self.assertEqual(eaves.apply(supplement, {'77': measured}), 1)
        self.assertEqual(supplement['elements'][0]['tags'][eaves.WHOLE_TAG], '7.3+11.1@77')


if __name__ == '__main__':
    unittest.main()
