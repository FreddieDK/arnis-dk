import unittest

import numpy as np
import shapely

import trees


class Heights:
    """Growth over the ground from a function of the UTM point."""

    def __init__(self, growth):
        self.growth = growth

    def sample(self, xs, ys):
        return np.asarray(self.growth(np.asarray(xs, dtype=float), np.asarray(ys, dtype=float)), dtype=np.float32)


def crown(cx, cy, top, radius):
    """A round crown, highest in its middle, uneven like leaves."""
    def growth(xs, ys):
        d = np.hypot(xs - cx, ys - cy)
        bumps = 0.6 * np.sin(xs * 2.3) * np.cos(ys * 1.7)
        return np.where(d <= radius, top - 2.5 * d / radius + bumps, 0.0)
    return growth


def together(*parts):
    return lambda xs, ys: np.maximum.reduce([p(xs, ys) for p in parts])


AREA = shapely.box(0, 0, 60, 60)


class TreeTests(unittest.TestCase):
    def test_each_crown_gets_one_trunk_at_its_top(self):
        found = trees.find(Heights(together(crown(15, 15, 12, 4), crown(40, 40, 9, 3))), AREA)
        self.assertEqual(len(found), 2)
        (x1, y1, h1), (x2, y2, h2) = sorted(found, key=lambda c: -c[2])
        self.assertLess(np.hypot(x1 - 15, y1 - 15), 2.0)
        self.assertLess(np.hypot(x2 - 40, y2 - 40), 2.0)
        self.assertGreater(h1, h2)

    def test_a_lamp_post_a_roof_and_a_lorry_are_no_tree(self):
        def post(xs, ys):
            return np.where((np.abs(xs - 10.5) < 0.5) & (np.abs(ys - 10.5) < 0.5), 6.0, 0.0)

        def lorry(xs, ys):
            return np.where((np.abs(xs - 30) < 1.2) & (np.abs(ys - 30) < 5), 3.6, 0.0)

        self.assertEqual(trees.find(Heights(together(post, lorry)), AREA), [])
        # A crown over a house is the house's.
        house = shapely.box(45, 45, 58, 58)
        self.assertEqual(trees.find(Heights(crown(51, 51, 10, 4)), AREA, buildings=[house]), [])

    def test_trees_join_the_supplement_as_nodes(self):
        from pyproj import Transformer
        to_latlon = Transformer.from_crs(25832, 4326, always_xy=True)
        supplement = {'arnis_dk': {'counts': {}}, 'elements': [{'type': 'node', 'id': 5, 'lat': 55.4, 'lon': 11.35}]}
        self.assertEqual(trees.append_elements(supplement, [(650000.0, 6140000.0, 11.6)], to_latlon), 1)
        node = supplement['elements'][-1]
        self.assertEqual(node['id'], 6)
        self.assertEqual(node['tags'], {'natural': 'tree', 'height': '12', trees.TAG: 'height_model'})
        self.assertEqual(supplement['arnis_dk']['counts']['trees'], 1)


if __name__ == '__main__':
    unittest.main()
