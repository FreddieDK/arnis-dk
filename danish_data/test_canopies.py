import unittest

import canopies

# A degree of latitude is 110.54 km; of longitude at 55.4 N about 63.2 km.
LAT, LON = 1 / 110540, 1 / (111320 * 0.5678)


def supplement(*buildings):
    """A supplement of rectangular buildings given as (tags, x0, y0, x1, y1) in metres."""
    elements, next_id = [], 1
    for tags, x0, y0, x1, y1 in buildings:
        ring = []
        for x, y in ((x0, y0), (x1, y0), (x1, y1), (x0, y1)):
            elements.append({'type': 'node', 'id': next_id, 'lat': 55.4 + y * LAT, 'lon': 11.35 + x * LON})
            ring.append(next_id)
            next_id += 1
        elements.append({'type': 'way', 'id': next_id, 'nodes': ring + ring[:1], 'tags': dict(tags)})
        next_id += 1
    return {'arnis_dk': {'counts': {}}, 'elements': elements}


def tags(doc):
    return [e['tags'] for e in doc['elements'] if e['type'] == 'way']


HOUSE = ({'building': 'apartments', 'arnis:bbr_id': 'bbr-1'}, 0, 0, 20, 10)


class CanopyTests(unittest.TestCase):
    def test_a_narrow_strip_against_a_registered_house_is_a_canopy(self):
        doc = supplement(HOUSE, ({'building': 'yes', 'arnis:geodanmark_id': 'geo-2'}, 2, -2.3, 14, 0))
        self.assertEqual(canopies.apply(doc), 1)
        house, strip = tags(doc)
        self.assertEqual(house['building'], 'apartments')
        self.assertEqual((strip['building'], strip['height']), ('roof', '3.0'))
        self.assertEqual(doc['arnis_dk']['counts']['canopies'], 1)

    def test_its_measured_edge_is_its_height(self):
        lean_to = {'building': 'yes', 'arnis:eave': '3.4', 'roof:shape': 'flat'}
        doc = supplement(HOUSE, (lean_to, 2, -2.3, 14, 0.1))
        canopies.apply(doc)
        self.assertEqual(tags(doc)[1], {'building': 'roof', 'height': '3.4'})

    def test_what_is_wide_registered_or_alone_stays_a_building(self):
        doc = supplement(
            HOUSE,
            # Wide enough for a room.
            ({'building': 'yes'}, 2, -4, 14, 0),
            # Known to the register: a narrow garage is still a garage.
            ({'building': 'garage', 'arnis:bbr_id': 'bbr-2'}, 20, 0, 22.5, 6),
            # Narrow, but out in the garden.
            ({'building': 'yes'}, 40, 40, 42, 48),
            # A mapped height stays as mapped.
            ({'building': 'yes', 'height': '6'}, 2, 10, 14, 12),
        )
        self.assertEqual(canopies.apply(doc), 0)
        self.assertEqual([t['building'] for t in tags(doc)], ['apartments', 'yes', 'garage', 'yes', 'yes'])
        self.assertNotIn('canopies', doc['arnis_dk']['counts'])


if __name__ == '__main__':
    unittest.main()
