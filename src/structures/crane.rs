//! Bundled tower crane, stamped at large construction sites and mapped `man_made=crane`.

use std::collections::HashMap;
use std::sync::OnceLock;

use super::schematic::{load_structure, place_structure, StructureSchematic};
use crate::block_definitions::WATER;
use crate::floodfill_cache::CoordinateBitmap;
use crate::land_cover::coord_hash;
use crate::trees::schematic::rotate_xz;
use crate::world_editor::WorldEditor;

static CRANE_BYTES: &[u8] = include_bytes!("../../assets/structures/crane.schem");

/// Minimum construction-site footprint (placed cells) before a crane appears.
const CRANE_MIN_CELLS: usize = 1500;
/// Chance (percent) that a large-enough site actually gets a crane.
const CRANE_SPAWN_PERCENT: u64 = 60;
/// How far out a mapped crane looks for water to swing its jib over.
const CRANE_WATER_REACH: i32 = 40;
/// Crane types the tower crane model does not fit.
const CRANE_TYPES_SKIPPED: [&str; 4] =
    ["travel_lift", "bridge_crane", "overhead_crane", "jib_crane"];

/// Arnis-DK: keys that make a `landuse=construction` area something else under works, not a
/// building plot: a zoo enclosure or a park being redone, a road or track being laid.
const WORKS_ON_KEYS: [&str; 9] = [
    "zoo",
    "attraction",
    "animal",
    "natural",
    "highway",
    "railway",
    "waterway",
    "aeroway",
    "golf",
];

/// Open grounds among `leisure=*` (and `construction=*`): laid out, not built up.
const OPEN_GROUNDS: [&str; 15] = [
    "park",
    "garden",
    "playground",
    "pitch",
    "dog_park",
    "nature_reserve",
    "recreation_ground",
    "village_green",
    "common",
    "golf_course",
    "miniature_golf",
    "track",
    "schoolyard",
    "picnic_site",
    "fitness_station",
];

/// `construction=*` values on a `landuse=construction` area that are no building: roads,
/// tracks, water and grounds, built with machines on the ground.
const NOT_BUILDINGS: [&str; 39] = [
    "highway",
    "road",
    "motorway",
    "motorway_link",
    "trunk",
    "trunk_link",
    "primary",
    "primary_link",
    "secondary",
    "secondary_link",
    "tertiary",
    "tertiary_link",
    "unclassified",
    "service",
    "living_street",
    "pedestrian",
    "footway",
    "cycleway",
    "path",
    "busway",
    "railway",
    "rail",
    "light_rail",
    "tram",
    "subway",
    "narrow_gauge",
    "parking",
    "landscape",
    "landscaping",
    "grass",
    "meadow",
    "cemetery",
    "zoo",
    "enclosure",
    "water",
    "canal",
    "basin",
    "reservoir",
    "pond",
];

/// Arnis-DK: whether a `landuse=construction` area puts up buildings, the only works a tower
/// crane stands over. OpenStreetMap marks works on other things with the same tag: Copenhagen
/// Zoo's wolf enclosure is `zoo=enclosure` and `landuse=construction`, and got a crane whose
/// jib hung 60 m over the wolves and the brown bears. An area that is also something else
/// (`WORKS_ON_KEYS`, an open `leisure` ground) or whose `construction=*` names no building
/// keeps its excavators and site props but gets no crane.
pub fn raises_buildings(tags: &HashMap<String, String>) -> bool {
    let open = |key: &str| {
        tags.get(key).is_some_and(|v| {
            OPEN_GROUNDS.contains(&v.as_str()) || NOT_BUILDINGS.contains(&v.as_str())
        })
    };
    !WORKS_ON_KEYS.iter().any(|k| tags.contains_key(*k))
        && !open("leisure")
        && !open("construction")
}

/// Parse the embedded crane once; `None` if the asset fails to load.
fn crane() -> Option<&'static StructureSchematic> {
    static CELL: OnceLock<Option<StructureSchematic>> = OnceLock::new();
    CELL.get_or_init(|| match load_structure(CRANE_BYTES) {
        Ok(s) => Some(s),
        Err(e) => {
            eprintln!("crane schem load failed: {e}");
            None
        }
    })
    .as_ref()
}

/// Place one crane at the centroid of a large-enough site that puts up buildings
/// (`raises_buildings`); mast on-site, jib overhangs (clipped at edge).
pub fn maybe_place_crane(
    editor: &mut WorldEditor,
    tags: &HashMap<String, String>,
    cells: &[(i32, i32)],
    building_footprints: &CoordinateBitmap,
) {
    if !editor.place_prop(super::Prop::Crane) || !raises_buildings(tags) {
        return;
    }
    if cells.len() < CRANE_MIN_CELLS {
        return;
    }
    let Some(schem) = crane() else {
        return;
    };
    // Centroid, then snap to the nearest actual cell so the mast lands on-site.
    let (mut sx, mut sz) = (0i64, 0i64);
    for &(x, z) in cells {
        sx += x as i64;
        sz += z as i64;
    }
    let cx = (sx / cells.len() as i64) as i32;
    let cz = (sz / cells.len() as i64) as i32;
    let (ax, az) = cells
        .iter()
        .copied()
        .min_by_key(|&(x, z)| {
            let (dx, dz) = ((x - cx) as i64, (z - cz) as i64);
            dx * dx + dz * dz
        })
        .unwrap_or((cx, cz));
    // Nor through a building, which if going up has a crane of its own.
    if editor.is_lc_water(ax, az) || building_footprints.contains(ax, az) {
        return;
    }
    if mapped_crane_on(editor.mapped_cranes(), cells).is_some() {
        return;
    }
    // Not every site gets one; random facing, seeded by anchor for tile-seam determinism.
    let h = coord_hash(ax, az);
    if h % 100 >= CRANE_SPAWN_PERCENT {
        return;
    }
    let rot = ((h >> 8) & 3) as u8;
    let base_y = editor.get_absolute_y(ax, 1, az);
    place_structure(editor, schem, ax, az, base_y, rot, None);
}

/// Stamp the crane with its mast at (x, z) on a building going up, turned by `roll`.
pub fn place_on_site(editor: &mut WorldEditor, x: i32, z: i32, base_y: i32, roll: u64) {
    if !editor.place_prop(super::Prop::Crane) || editor.is_lc_water(x, z) {
        return;
    }
    let Some(schem) = crane() else {
        return;
    };
    place_structure(editor, schem, x, z, base_y, (roll & 3) as u8, None);
}

/// A mapped crane standing on the site, which then gets no crane of its own.
pub fn mapped_crane_on(cranes: &[(i32, i32)], cells: &[(i32, i32)]) -> Option<(i32, i32)> {
    let (Some(min_x), Some(max_x), Some(min_z), Some(max_z)) = (
        cells.iter().map(|c| c.0).min(),
        cells.iter().map(|c| c.0).max(),
        cells.iter().map(|c| c.1).min(),
        cells.iter().map(|c| c.1).max(),
    ) else {
        return None;
    };
    cranes
        .iter()
        .filter(|&&(x, z)| (min_x..=max_x).contains(&x) && (min_z..=max_z).contains(&z))
        .find(|crane| cells.contains(crane))
        .copied()
}

/// Unit step from the mast toward the jib tip once the model is turned `rot` quarters.
fn jib_direction(schem: &StructureSchematic, rot: u8) -> (i32, i32) {
    let (w, l) = (schem.width, schem.length);
    let (ax, az) = rotate_xz(schem.anchor_x, schem.anchor_z, w, l, rot);
    let (dx, dz) = schem
        .voxels
        .iter()
        .map(|&(vx, _, vz, _)| {
            let (rx, rz) = rotate_xz(vx, vz, w, l, rot);
            (rx - ax, rz - az)
        })
        .max_by_key(|&(dx, dz)| dx * dx + dz * dz)
        .unwrap_or((0, 1));
    if dx.abs() >= dz.abs() {
        (dx.signum(), 0)
    } else {
        (0, dz.signum())
    }
}

/// Quarter turn from a `direction` tag in degrees clockwise from north.
fn quarter_for_bearing(schem: &StructureSchematic, degrees: f64) -> u8 {
    let rad = degrees.to_radians();
    let (want_x, want_z) = (rad.sin(), -rad.cos());
    (0..4u8)
        .max_by(|&a, &b| {
            let dot = |r| {
                let (dx, dz) = jib_direction(schem, r);
                f64::from(dx) * want_x + f64::from(dz) * want_z
            };
            dot(a).total_cmp(&dot(b))
        })
        .unwrap_or(0)
}

/// Stamp the crane at a mapped `man_made=crane`, its jib swung over nearby water when there is some.
pub fn place_mapped(
    editor: &mut WorldEditor,
    x: i32,
    z: i32,
    tags: &HashMap<String, String>,
    building_footprints: &CoordinateBitmap,
) {
    if !editor.place_prop(super::Prop::Crane) {
        return;
    }
    let kind = tags.get("crane:type").map(String::as_str).unwrap_or("");
    // Cranes inside halls run on the roof beams.
    if CRANE_TYPES_SKIPPED.contains(&kind)
        || tags.get("indoor").map(String::as_str) == Some("yes")
        || building_footprints.contains(x, z)
    {
        return;
    }
    let Some(schem) = crane() else {
        return;
    };
    let wet = |px: i32, pz: i32| {
        editor.is_lc_water(px, pz)
            || editor.check_for_block_absolute(
                px,
                editor.get_absolute_y(px, 0, pz),
                pz,
                Some(&[WATER]),
                None,
            )
    };
    let water_toward = |rot: u8| {
        let (dx, dz) = jib_direction(schem, rot);
        (8..=CRANE_WATER_REACH)
            .step_by(4)
            .filter(|d| wet(x + dx * d, z + dz * d))
            .count()
    };
    let rot = match (0..4u8).max_by_key(|&r| water_toward(r)) {
        Some(r) if water_toward(r) > 0 => r,
        _ => match tags
            .get("direction")
            .and_then(|d| d.trim().parse::<f64>().ok())
        {
            Some(deg) => quarter_for_bearing(schem, deg),
            None => (coord_hash(x, z) & 3) as u8,
        },
    };
    let base_y = editor.get_absolute_y(x, 1, z);
    place_structure(editor, schem, x, z, base_y, rot, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jib_turns_with_the_model_and_bearings_pick_the_matching_quarter() {
        let c = crane().expect("embedded crane should parse");
        let dirs: Vec<(i32, i32)> = (0..4).map(|r| jib_direction(c, r)).collect();
        // Four quarter turns point the jib four different ways.
        for (i, a) in dirs.iter().enumerate() {
            for b in &dirs[i + 1..] {
                assert_ne!(a, b);
            }
        }
        assert_eq!(jib_direction(c, quarter_for_bearing(c, 90.0)), (1, 0));
        assert_eq!(jib_direction(c, quarter_for_bearing(c, 180.0)), (0, 1));
    }

    #[test]
    fn a_site_with_a_mapped_crane_on_it_gets_none_of_its_own() {
        let site: Vec<(i32, i32)> = (0..40).flat_map(|x| (0..40).map(move |z| (x, z))).collect();
        assert_eq!(
            mapped_crane_on(&[(100, 100), (20, 20)], &site),
            Some((20, 20))
        );
        assert_eq!(mapped_crane_on(&[(100, 100), (45, 20)], &site), None);
        assert_eq!(mapped_crane_on(&[], &site), None);
    }

    #[test]
    fn only_a_site_putting_up_buildings_gets_a_crane() {
        use crate::element_processing::building_test_support::tag_map;
        let site = |extra: &[(&str, &str)]| {
            let mut tags = vec![("landuse", "construction")];
            tags.extend_from_slice(extra);
            raises_buildings(&tag_map(&tags))
        };
        assert!(site(&[]));
        assert!(site(&[("construction", "residential")]));
        assert!(site(&[
            ("construction", "commercial"),
            ("name", "Hængslet")
        ]));
        assert!(site(&[("construction", "yes")]));
        assert!(site(&[("leisure", "stadium")]));
        // Copenhagen Zoo's wolf enclosure (way 172691893).
        assert!(!site(&[
            ("zoo", "enclosure"),
            ("animal", "wolf"),
            ("barrier", "fence"),
            ("name", "Ulve"),
        ]));
        // A road (Nordhavnsvej, way 1207882090), a canal being dug, a park redone.
        assert!(!site(&[("construction", "road"), ("opening_date", "2027")]));
        assert!(!site(&[("construction", "canal"), ("natural", "water")]));
        assert!(!site(&[("leisure", "park")]));
        assert!(!site(&[("construction", "playground")]));
    }

    /// The crane's jib stands 60 blocks up: a site that is not raising buildings is left
    /// without one however big it is.
    #[test]
    fn a_zoo_enclosure_under_works_gets_no_crane() {
        use crate::coordinate_system::cartesian::XZBBox;
        use crate::element_processing::building_test_support::{tag_map, test_editor};
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 400, 400).unwrap();
        let footprints = CoordinateBitmap::new(&xzbbox);
        let crane_on = |at: i32, tags: &[(&str, &str)]| {
            let mut editor = test_editor(&xzbbox);
            let cells: Vec<(i32, i32)> = (at..at + 50)
                .flat_map(|x| (at..at + 50).map(move |z| (x, z)))
                .collect();
            maybe_place_crane(&mut editor, &tag_map(tags), &cells, &footprints);
            // The mast, 30 blocks up.
            cells
                .iter()
                .any(|&(x, z)| editor.block_exists_absolute(x, editor.get_absolute_y(x, 30, z), z))
        };
        // A site whose random roll grants a crane, then the same site as an enclosure.
        let at = (100..140)
            .find(|&at| crane_on(at, &[("landuse", "construction")]))
            .expect("some site gets a crane");
        let enclosure = [
            ("landuse", "construction"),
            ("zoo", "enclosure"),
            ("animal", "wolf"),
        ];
        assert!(!crane_on(at, &enclosure));
    }

    #[test]
    fn crane_asset_parses_to_voxels() {
        let c = crane().expect("embedded crane should parse");
        assert!(c.voxels.len() > 500, "too few voxels: {}", c.voxels.len());
    }
}
