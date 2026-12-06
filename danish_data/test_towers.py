import json
import unittest
from datetime import datetime, timezone

import numpy as np

import towers

AT = datetime(2026, 12, 6, tzinfo=timezone.utc)
BBR = [{'id_lokalId': 'bbr-church', 'status': '6', 'byg021BygningensAnvendelse': '414'},
       {'id_lokalId': 'bbr-house', 'status': '6', 'byg021BygningensAnvendelse': '120'}]


def outline(points):
    """A POLYGON Z as GeoDanmark sends it, closed."""
    ring = points + [points[0]]
    return 'POLYGON Z((' + ', '.join(f'{x} {y} {z}' for x, y, z in ring) + '))'


# A nave of 30 by 12 m with its roof edge at 60 m, and at its west end a tower of 8 by 8 m
# whose corners stand at 78 m.
CHURCH = [(8, 0, 60), (30, 0, 60), (30, 12, 60), (8, 12, 60), (8, 10, 78), (0, 10, 78), (0, 2, 78), (8, 2, 78)]


def row(points, bbr='bbr-church', ident='geo-1'):
    return {'id_lokalId': ident, 'BBRUUID': bbr, 'geometri': outline(points)}


class Heights:
    """Ground at 50 m everywhere; above it a tower top at `top` metres."""

    def __init__(self, top):
        self.top = top

    def sample_terrain(self, xs, ys):
        return np.full(np.asarray(xs).size, 50.0, dtype=np.float32)

    def sample(self, xs, ys):
        return np.full(np.asarray(xs).size, self.top, dtype=np.float32)


class TowerTests(unittest.TestCase):
    def test_the_high_corners_of_a_church_are_its_tower(self):
        found = towers.find([row(CHURCH)], BBR, AT)
        self.assertEqual(len(found), 1)
        tower = found[0]
        self.assertEqual(tower['church'], 'geo-1')
        self.assertEqual(sorted(tower['ring']), [(0.0, 2.0), (0.0, 10.0), (8.0, 2.0), (8.0, 10.0)])
        self.assertAlmostEqual(tower['eave'], 78.0)
        self.assertAlmostEqual(tower['side'], 8.0)

    def test_the_ring_may_begin_in_the_middle_of_the_tower(self):
        turned = CHURCH[5:] + CHURCH[:5]
        found = towers.find([row(turned)], BBR, AT)
        self.assertEqual(len(found), 1)
        self.assertEqual(len(found[0]['ring']), 4)

    def test_only_churches_and_only_real_towers(self):
        # The same outline on a house is left alone.
        self.assertEqual(towers.find([row(CHURCH, bbr='bbr-house')], BBR, AT), [])
        # A gable: corners that rise along one wall enclose a sliver, not a tower.
        gable = [(0, 0, 60), (30, 0, 60), (30, 12, 60), (0, 12, 60), (0, 8, 70), (0.3, 6, 71), (0, 4, 70)]
        self.assertEqual(towers.find([row(gable)], BBR, AT), [])
        # A raised half of the building is a storey, not a tower.
        half = [(0, 0, 60), (30, 0, 60), (30, 12, 60), (16, 12, 60), (16, 12.1, 70), (0, 12, 70), (0, 0.1, 70),
                (16, 0.1, 70)]
        self.assertEqual(towers.find([row(half)], BBR, AT), [])
        # An outline without heights, and one with a courtyard, say nothing.
        self.assertEqual(towers.corners('POLYGON ((0 0, 1 0, 1 1, 0 0))'), [])
        self.assertEqual(towers.corners('POLYGON Z((0 0 1, 9 0 1, 9 9 1, 0 0 1), (1 1 1, 2 1 1, 2 2 1, 1 1 1))'), [])

    def test_a_tall_point_is_a_spire_and_a_low_one_a_saddle_roof(self):
        tower = towers.find([row(CHURCH)], BBR, AT)[0]
        spire = towers.part_tags(tower, towers.measure([tower], Heights(45.0))[tower['key']])
        self.assertEqual((spire['building:part'], spire[towers.TAG]), ('bell_tower', 'geo-1'))
        self.assertNotIn('building:material', spire, 'the tower takes the walls of its church')
        self.assertEqual((spire['height'], spire['roof:shape'], spire['roof:height']), ('45.0', 'pyramidal', '17.0'))
        saddle = towers.part_tags(tower, towers.measure([tower], Heights(32.0))[tower['key']])
        self.assertEqual((saddle['height'], saddle['roof:shape'], saddle['roof:height']), ('32.0', 'gabled', '4.0'))
        flat = towers.part_tags(tower, towers.measure([tower], Heights(28.5))[tower['key']])
        self.assertEqual((flat['height'], flat['roof:shape']), ('28.0', 'flat'))
        self.assertNotIn('roof:height', flat)

    def test_towers_join_the_supplement_as_building_parts_once_measured(self):
        supplement = {'arnis_dk': {'counts': {}}, 'elements': []}
        self.assertEqual(towers.add(supplement, [row(CHURCH)], BBR, AT, None), 0, 'no height model, no tower')
        self.assertEqual(supplement['elements'], [])
        self.assertEqual(towers.add(supplement, [row(CHURCH)], BBR, AT, Heights(45.0)), 1)
        ways = [e for e in supplement['elements'] if e['type'] == 'way']
        nodes = {e['id'] for e in supplement['elements'] if e['type'] == 'node'}
        self.assertEqual(len(ways), 1)
        self.assertEqual(ways[0]['nodes'][0], ways[0]['nodes'][-1])
        self.assertTrue(set(ways[0]['nodes']) <= nodes)
        self.assertEqual(supplement['arnis_dk']['counts']['church_towers'], 1)
        json.dumps(supplement)


if __name__ == '__main__':
    unittest.main()
