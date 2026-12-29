//! Optional Danish building supplement. Terrain always stays with upstream Arnis.
use crate::args::Args;
use crate::coordinate_system::geographic::LLBBox;
use crate::osm_parser::{self, ProcessedElement, ProcessedMemberRole, ProcessedNode, ProcessedWay};
use geo::{Area, BooleanOps, BoundingRect, Contains, LineString, MultiPolygon, Polygon};
use std::collections::{HashMap, HashSet};

fn ring(way: &ProcessedWay) -> LineString<f64> {
    LineString::from(
        way.nodes
            .iter()
            .map(|n| (n.x as f64, n.z as f64))
            .collect::<Vec<_>>(),
    )
}

fn footprint(element: &ProcessedElement) -> Option<MultiPolygon<f64>> {
    if !element.tags().contains_key("building") && !element.tags().contains_key("building:part") {
        return None;
    }
    let polygons = match element {
        ProcessedElement::Way(w) => vec![Polygon::new(ring(w), vec![])],
        ProcessedElement::Relation(r) => {
            let holes: Vec<_> = r
                .members
                .iter()
                .filter(|m| m.role == ProcessedMemberRole::Inner)
                .map(|m| ring(&m.way))
                .collect();
            r.members
                .iter()
                .filter(|m| m.role == ProcessedMemberRole::Outer)
                .map(|m| {
                    let exterior = Polygon::new(ring(&m.way), vec![]);
                    let interiors = holes
                        .iter()
                        .filter(|h| {
                            h.0.first()
                                .is_some_and(|p| exterior.contains(&geo::Point(*p)))
                        })
                        .cloned()
                        .collect();
                    Polygon::new(exterior.exterior().clone(), interiors)
                })
                .collect()
        }
        _ => return None,
    };
    let result = MultiPolygon(polygons);
    (result.unsigned_area() > 0.0).then_some(result)
}

#[derive(Default)]
struct Index {
    cells: HashMap<(i32, i32), Vec<usize>>,
    shapes: HashMap<usize, MultiPolygon<f64>>,
}

fn cells(shape: &MultiPolygon<f64>) -> Vec<(i32, i32)> {
    let Some(b) = shape.bounding_rect() else {
        return vec![];
    };
    let mut result = Vec::new();
    for x in (b.min().x as i32).div_euclid(64)..=(b.max().x as i32).div_euclid(64) {
        for z in (b.min().y as i32).div_euclid(64)..=(b.max().y as i32).div_euclid(64) {
            result.push((x, z));
        }
    }
    result
}

impl Index {
    fn insert(&mut self, index: usize, shape: MultiPolygon<f64>) {
        for cell in cells(&shape) {
            self.cells.entry(cell).or_default().push(index);
        }
        self.shapes.insert(index, shape);
    }

    fn overlaps(&self, shape: &MultiPolygon<f64>) -> Vec<(usize, f64)> {
        let candidates: HashSet<_> = cells(shape)
            .iter()
            .filter_map(|c| self.cells.get(c))
            .flatten()
            .copied()
            .collect();
        let area = shape.unsigned_area();
        let mut result = Vec::new();
        for index in candidates {
            let other = &self.shapes[&index];
            let intersection = shape.intersection(other).unsigned_area();
            // Shared edges have zero area and do not count as duplicate buildings.
            if intersection > 0.0 {
                result.push((
                    index,
                    intersection / (area + other.unsigned_area() - intersection),
                ));
            }
        }
        result.sort_by_key(|(i, _)| *i);
        result
    }

    fn remove(&mut self, index: usize) {
        if let Some(shape) = self.shapes.remove(&index) {
            for cell in cells(&shape) {
                if let Some(list) = self.cells.get_mut(&cell) {
                    list.retain(|&i| i != index);
                }
            }
        }
    }
}

/// An OSM building gives way to the register houses inside it when it is a whole block
/// drawn as one outline: at least this many houses lie mostly inside it, not counting
/// outbuildings or anything under [`BLOCK_HOUSE_MIN_AREA`] (a villa drawn with its garage
/// is one building, not a block)...
const BLOCK_MIN_HOUSES: usize = 3;
const BLOCK_HOUSE_MIN_AREA: f64 = 25.0;
const OUTBUILDINGS: [&str; 8] = [
    "shed",
    "garage",
    "garages",
    "carport",
    "greenhouse",
    "roof",
    "hut",
    "outbuilding",
];
/// ...each with at least this share of its own area inside the block...
const BLOCK_HOUSE_INSIDE: f64 = 0.5;
/// ...and at most this share in other OSM buildings (outlines differ by a few decimetres)...
const BLOCK_HOUSE_ELSEWHERE: f64 = 0.05;
/// ...and together the houses cover at least this share of the block, without stacking
/// (at most the second share), and none covers most of it alone (a building with an annex).
const BLOCK_COVERED: (f64, f64) = (0.6, 1.1);
const BLOCK_ONE_HOUSE: f64 = 0.75;

/// Single buildings that may well be split in the register (a nave and a tower) but whose
/// OSM outline and tags describe the whole.
fn splittable(element: &ProcessedElement) -> bool {
    let tags = element.tags();
    !tags.contains_key("building:part")
        && !tags.contains_key("historic")
        && !tags.get("building").is_some_and(|v| {
            matches!(
                v.as_str(),
                "church" | "cathedral" | "chapel" | "castle" | "mosque" | "synagogue" | "temple"
            )
        })
}

/// The OSM buildings that are blocks of register houses (see [`BLOCK_MIN_HOUSES`]), each
/// with the incoming houses that replace it.
fn blocks(
    existing: &[ProcessedElement],
    incoming: &[ProcessedElement],
    index: &Index,
    matches: &[Option<(MultiPolygon<f64>, Vec<(usize, f64)>)>],
) -> HashMap<usize, Vec<usize>> {
    let house = |j: usize, area: f64| {
        area >= BLOCK_HOUSE_MIN_AREA
            && !incoming[j]
                .tags()
                .get("building")
                .is_some_and(|v| OUTBUILDINGS.contains(&v.as_str()))
    };
    let mut inside: HashMap<usize, Vec<(usize, f64, bool)>> = HashMap::new();
    for (j, matched) in matches.iter().enumerate() {
        let Some((shape, overlaps)) = matched else {
            continue;
        };
        let area = shape.unsigned_area();
        // The shared area back from the IoU: iou = s / (a + b - s).
        let shared: Vec<(usize, f64)> = overlaps
            .iter()
            .map(|&(i, iou)| {
                (
                    i,
                    iou * (area + index.shapes[&i].unsigned_area()) / (1.0 + iou),
                )
            })
            .collect();
        let total: f64 = shared.iter().map(|(_, s)| s).sum();
        if let Some(&(i, s)) = shared.iter().max_by(|a, b| a.1.total_cmp(&b.1)) {
            if s >= BLOCK_HOUSE_INSIDE * area && total - s <= BLOCK_HOUSE_ELSEWHERE * area {
                inside.entry(i).or_default().push((j, s, house(j, area)));
            }
        }
    }
    inside
        .into_iter()
        .filter(|(i, houses)| {
            let area = index.shapes[i].unsigned_area();
            let covered: f64 = houses.iter().map(|(_, s, _)| s).sum();
            let largest = houses.iter().map(|(_, s, _)| *s).fold(0.0, f64::max);
            houses.iter().filter(|(_, _, main)| *main).count() >= BLOCK_MIN_HOUSES
                && splittable(&existing[*i])
                && covered >= BLOCK_COVERED.0 * area
                && covered <= BLOCK_COVERED.1 * area
                && largest <= BLOCK_ONE_HOUSE * area
        })
        .map(|(i, houses)| (i, houses.into_iter().map(|(j, _, _)| j).collect()))
        .collect()
}

/// A house that replaces a block keeps the block's look where the register says nothing.
/// On a house cut out of a block that OSM draws as one outline: the block's id. The
/// building code gives these houses a calm front and builds one block's houses alike.
pub const BLOCK_HOUSE_TAG: &str = "arnis:block_house";

/// The block a house was cut out of, if it was.
pub fn block_of(tags: &HashMap<String, String>) -> Option<u64> {
    tags.get(BLOCK_HOUSE_TAG)?.parse().ok()
}

/// The largest footprint, in square metres, of a register house that keeps a calm front.
/// Three in four houses of a Danish town centre are this size or smaller; above it a
/// front is long enough to carry upstream's dressing.
pub const CALM_MAX_FOOTPRINT_M2: f64 = 200.0;

/// Roof coverings the register only records on a pitched roof: clay and concrete tiles,
/// fibre cement and thatch. Felt is left out, as it covers flat roofs too. Supplements from
/// before December 2026 call the concrete tiles `concrete`.
const PITCHED_ROOF_MATERIALS: [&str; 5] = [
    "roof_tiles",
    "concrete_tiles",
    "concrete",
    "fibercement",
    "thatch",
];

/// Whether a roof is said to be flat and to be covered with something only ever laid on a
/// pitch: clay tile or thatch. The register records the covering of the main roof, which
/// a flat-topped block of shops does not have; the flat top, measured or mapped, is the
/// one to believe, and the covering says nothing about it.
pub fn flat_under_a_pitched_covering(tags: &HashMap<String, String>) -> bool {
    tags.get("roof:shape").is_some_and(|s| s == "flat")
        && tags
            .get("roof:material")
            .is_some_and(|m| matches!(m.as_str(), "roof_tiles" | "thatch"))
}

/// Whether the register says a building's roof is flat: built-up felt, code 1, which BBR
/// names "Built-up (fladt tag)". A measured rise over such a roof is a higher block, a lift
/// housing or a parapet, not a pitch; built as a gable it stood as a saddle roof over a
/// stepped block of flats (the modern harbour districts, where the district models lay every
/// block flat).
pub fn flat_by_register(tags: &HashMap<String, String>) -> bool {
    tags.get("roof:material").is_some_and(|m| m == "built_up")
}

/// Whether a building comes from the Danish register (BBR or GeoDanmark).
pub fn is_register_house(tags: &HashMap<String, String>) -> bool {
    tags.contains_key("arnis:bbr_id") || tags.contains_key("arnis:geodanmark_id")
}

/// Whether a building keeps a calm front: its material, windows, doors and roof, and none
/// of the dressing a narrow front has no room for. A house cut out of a block always
/// does; so does a small house the registers know, unless OSM marks it as a sight.
pub fn calm_front(tags: &HashMap<String, String>, footprint_blocks: usize, scale: f64) -> bool {
    if tags.contains_key(BLOCK_HOUSE_TAG) {
        return true;
    }
    let from_register =
        tags.contains_key("arnis:bbr_id") || tags.contains_key("arnis:geodanmark_id");
    let sight = ["historic", "heritage", "wikidata", "tourism"]
        .iter()
        .any(|key| tags.contains_key(*key))
        || matches!(
            tags.get("building").map(String::as_str),
            Some("church" | "chapel" | "cathedral")
        );
    from_register
        && !sight
        && !tags.contains_key("building:part")
        && footprint_blocks as f64 <= CALM_MAX_FOOTPRINT_M2 * scale * scale
}

/// On a building the supplement measured: its walls, in metres from the ground to the
/// eaves (`danish_data/eaves.py`). With it come `roof:height` or `roof:shape=flat`.
pub const EAVE_TAG: &str = "arnis:eave";

/// What was measured of a building: its eaves, and its roof's rise or that it is flat.
const MEASURED: [&str; 4] = [EAVE_TAG, "roof:height", "roof:shape", WHOLE_ROOF_TAG];
/// An OSM building drawn otherwise than the register draws it takes the measurement of the
/// register building that covers at least this share of it: a house mapped with its
/// carport stands as tall as the house, and a shed mapped a little off as tall as the shed.
/// Where none does but the measured ones under it together do, as under a row mapped as
/// one outline, it takes the one in the middle of them by height, each counted by the
/// ground it covers.
const COVERS_MOST: f64 = 0.5;

/// What a register building measured lends the OSM building it covers `share` of.
type Lent = (f64, [Option<String>; 4]);

/// What the walls and roof of an OSM building without a register building of its own are
/// made of, when it was built and how many storeys it has: what the register says of most
/// of the ground under it. Without the material the generator does not know a brick house
/// for one, and reads its sunlit wall as paint; without the year it cannot tell which of
/// its neighbours it was built with (`agree_on_walls`). And the colours the aerial photos
/// showed of it.
const LENT_MATERIALS: [&str; 6] = [
    "building:material",
    "roof:material",
    "start_date",
    "building:levels",
    WALL_TAG,
    ROOF_COLOUR_TAG,
];

/// On a building whose wall the colour model knows (`danish_data/colours.py`, measured in the
/// oblique aerial photos of all of Denmark): "red" or "yellow" for bare brick, or the colour
/// of its paint or render as #rrggbb.
pub const WALL_TAG: &str = "arnis:wall";
/// And the colour of its roof, as #rrggbb.
pub const ROOF_COLOUR_TAG: &str = "arnis:roof_colour";

/// The wall the colour model gives a building, unless OpenStreetMap or the landmark table
/// says what it looks like. The model keeps only what the photos showed plainly, so a wall
/// here is never `Unreadable`.
pub fn modelled_wall(tags: &HashMap<String, String>) -> Option<(FacadeWall, (u8, u8, u8))> {
    let mapped = [
        MAPPED_WALL_TAG,
        "building:colour",
        crate::danish_landmarks::LANDMARK_TAG,
    ];
    if mapped.iter().any(|key| tags.contains_key(*key)) {
        return None;
    }
    match tags.get(WALL_TAG)?.as_str() {
        "red" => Some((FacadeWall::RedBrick, (150, 80, 60))),
        "yellow" => Some((FacadeWall::YellowBrick, (215, 185, 130))),
        colour => crate::colors::color_text_to_rgb_tuple(colour).map(|c| (FacadeWall::Paint, c)),
    }
}

/// The roof colour the colour model gives a building. A mapped `roof:colour` goes before it
/// wherever a roof is chosen.
pub fn modelled_roof(tags: &HashMap<String, String>) -> Option<(u8, u8, u8)> {
    if tags.contains_key(crate::danish_landmarks::LANDMARK_TAG) {
        return None;
    }
    crate::colors::color_text_to_rgb_tuple(tags.get(ROOF_COLOUR_TAG)?)
}

/// Whether an OSM building takes `key` from the register. Not the wall material where OSM
/// maps the wall's colour: the register calls a plastered house brick, and the brick then
/// turned the mapped colour into brick. Thorvaldsens Museum, Copenhagen, mapped ochre, stood
/// in red brick.
fn takes_from_register(osm: &HashMap<String, String>, key: &str) -> bool {
    !osm.contains_key(key) && !(key == "building:material" && osm.contains_key("building:colour"))
}

/// The value most of an outline's ground has, counted by the share each register building
/// covers: at least `COVERS_MOST` of the outline, and more than half of what the register
/// has on it at all. Two register buildings on the same ground, one saying a thing and
/// the other not, settle nothing.
fn most_of(shares: &[(f64, Option<String>)]) -> Option<String> {
    let mut by_value: HashMap<&str, f64> = HashMap::new();
    let mut all = 0.0;
    for (share, value) in shares {
        all += share;
        if let Some(value) = value {
            *by_value.entry(value.as_str()).or_default() += share;
        }
    }
    by_value
        .into_iter()
        .filter(|(_, share)| *share >= COVERS_MOST && *share > all / 2.0)
        .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(a.0)))
        .map(|(value, _)| value.to_string())
}

/// The measurement an OSM building takes from those lent to it, if they cover enough.
fn lent_measurement(mut lent: Vec<Lent>) -> Option<[Option<String>; 4]> {
    let eave = |l: &Lent| {
        l.1[0]
            .as_ref()
            .and_then(|e| e.parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    let total: f64 = lent.iter().map(|l| l.0).sum();
    if let Some(most) = lent.iter().position(|l| l.0 >= COVERS_MOST) {
        return Some(lent.swap_remove(most).1);
    }
    if total < COVERS_MOST {
        return None;
    }
    lent.sort_by(|a, b| eave(a).total_cmp(&eave(b)));
    let mut below = 0.0;
    for l in lent {
        below += l.0;
        if below >= total / 2.0 {
            return Some(l.1);
        }
    }
    None
}

/// Homes whose storeys the register counts but whose roof was not measured stand at this
/// many metres a storey, as their measured neighbours do: beside those, Arnis' own storeys
/// and its taller ground floor would leave them two to three metres too tall.
const STOREY_M: f64 = 3.0;
/// An untyped building this small that nobody measured is a shed, and stands as one.
const SHED_M2: f64 = 30.0;
const SHED_EAVE_M: f64 = 2.5;
/// Buildings whose height no storey count tells: halls, spires and tanks.
const ANY_HEIGHT: [&str; 23] = [
    "church",
    "cathedral",
    "chapel",
    "religious",
    "mosque",
    "synagogue",
    "castle",
    "palace",
    "tower",
    "industrial",
    "warehouse",
    "hangar",
    "manufacture",
    "factory",
    "stadium",
    "grandstand",
    "sports_hall",
    "sports_centre",
    "greenhouse",
    "silo",
    "storage_tank",
    "ship",
    "construction",
];
/// What stands at this height where nobody measured or counted it: one storey. Not a large
/// building, which is as likely a new block the laser has not flown over.
const UNKNOWN_EAVE_M: f64 = 3.5;
const UNKNOWN_M2: f64 = 400.0;
const HOMES: [&str; 10] = [
    "house",
    "detached",
    "semidetached_house",
    "terrace",
    "bungalow",
    "apartments",
    "residential",
    "dormitory",
    "farm",
    "cabin",
];

/// Gives the buildings that were not measured the eaves their storeys put them at, and those
/// nobody counted either one storey: the generator's own guess is two to four and a tall
/// roof. Returns how many stand as measured, how many at their storeys, and how many are
/// left to the generator.
fn level_the_unmeasured(elements: &mut [ProcessedElement], scale: f64) -> (usize, usize, usize) {
    let (mut measured, mut by_storeys, mut left) = (0, 0, 0);
    for element in elements {
        let area =
            footprint(element).map_or(f64::MAX, |shape| shape.unsigned_area() / (scale * scale));
        let tags = match element {
            ProcessedElement::Way(w) => &mut w.tags,
            ProcessedElement::Relation(r) => &mut r.tags,
            _ => continue,
        };
        if !tags.contains_key("building") || tags.contains_key("building:part") {
            continue;
        }
        if tags.contains_key(EAVE_TAG) || tags.contains_key("height") {
            measured += 1;
            continue;
        }
        let kind = tags.get("building").cloned().unwrap_or_default();
        let raised = tags.contains_key("min_height") || tags.contains_key("building:min_level");
        let sight = ["historic", "heritage", "wikidata", "tourism"]
            .iter()
            .any(|key| tags.contains_key(*key));
        if raised
            || (!HOMES.contains(&kind.as_str()) && (sight || ANY_HEIGHT.contains(&kind.as_str())))
        {
            left += 1;
            continue;
        }
        let eave = match counted_levels(tags) {
            // The storeys of the property on one of its sheds.
            Some(levels) if levels >= 3.0 && area < SHED_M2 => SHED_EAVE_M,
            Some(levels) => levels.floor() * STOREY_M,
            None if kind == "yes" && area < SHED_M2 => SHED_EAVE_M,
            None if area > UNKNOWN_M2 => {
                left += 1;
                continue;
            }
            None => UNKNOWN_EAVE_M,
        };
        tags.insert(EAVE_TAG.into(), format!("{eave:.1}"));
        by_storeys += 1;
    }
    (measured, by_storeys, left)
}

/// The measured eaves of a building, in metres over the ground, where it is built as
/// measured: not under a mapped `height`, which says more, and not for a part or a raised
/// volume, whose place in its building the mapped levels give.
fn measured_eave(tags: &HashMap<String, String>) -> Option<f64> {
    if [
        "height",
        "building:part",
        "min_height",
        "building:min_level",
    ]
    .iter()
    .any(|key| tags.contains_key(*key))
    {
        return None;
    }
    tags.get(EAVE_TAG)?
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|m| m.is_finite() && (1.0..=200.0).contains(m))
}

fn counted_levels(tags: &HashMap<String, String>) -> Option<f64> {
    tags.get("building:levels")
        .and_then(|l| l.trim().parse::<f64>().ok())
        .filter(|l| l.is_finite() && *l >= 1.0)
}

/// The rise of a measured building's roof over its eaves, in metres; None for a flat one.
pub fn measured_rise(tags: &HashMap<String, String>) -> Option<f64> {
    measured_eave(tags)?;
    if tags.get("roof:shape").is_some_and(|shape| shape == "flat") {
        return None;
    }
    tags.get("roof:height")?
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|m| m.is_finite() && *m > 0.0)
}

/// The rows of wall a measured building is built with, at a block a metre. The eaves of a
/// pitched roof lie on top of the walls, so the walls are as tall as the eaves stand. A
/// flat roof's edge was measured at its top, and its deck lies on the walls, so they stop
/// a row short of it where the storeys still fit under it.
pub fn measured_walls(tags: &HashMap<String, String>) -> Option<i32> {
    let rows = (measured_eave(tags)?.round() as i32).max(3);
    let flat = tags.get("roof:shape").is_some_and(|shape| shape == "flat");
    let needed = 3 * counted_levels(tags).map_or(1, |l| l.floor() as i32);
    Some(if flat && rows - 1 >= needed.max(3) {
        rows - 1
    } else {
        rows
    })
}

/// A low house: measured walls of at most this many rows.
pub const LOW_HOUSE_WALLS: i32 = 5;

/// Whether a measured building is a low house: one storey under a pitched roof. Its roof is
/// as tall as its walls; built a block a metre that read as a roof with a house under it. It
/// is built with its measured walls and a plain low gable (`low_roof_rows`). For four days
/// it had a flat roof, which suits a villa road; but Rønne, where nine houses in ten are
/// low and tiled, lost nearly every pitched roof it has.
///
/// A thatched house is not one: its tall roof is what it is known by, and the register
/// says it has one (no flat roof is thatched). It keeps the roof measured over it.
pub fn low_house(tags: &HashMap<String, String>) -> bool {
    measured_rise(tags).is_some()
        && measured_walls(tags).is_some_and(|w| w <= LOW_HOUSE_WALLS)
        && !thatched(tags)
}

/// A mansard is a storey in the roof: a steep band of some three metres and a flatter top
/// over it. Measured lower than this it is none, and drawn as one it is a band with a lid.
const MANSARD_RISE_M: f64 = 5.0;

/// Whether a building was measured with a roof too low to be a mansard.
pub fn too_low_for_a_mansard(tags: &HashMap<String, String>) -> bool {
    measured_rise(tags).is_some_and(|rise| rise < MANSARD_RISE_M)
}

/// A low house of fewer cells than this is a shed or a garage, and keeps a flat roof.
pub const LOW_ROOF_FROM_CELLS: usize = 40;

/// The rows of a low house's roof across `span` cells: one to three, and always so few that
/// it is laid in slabs, a smooth slope that closes in a ridge rather than a flight of steps.
/// Never more than was measured.
pub fn low_roof_rows(tags: &HashMap<String, String>, span: f64) -> Option<i32> {
    let reach = ((span - 1.0) / 2.0).floor().max(1.0);
    let rows = ((reach * 0.74) as i32).clamp(1, 3);
    Some(rows.min(measured_roof_rows(tags)?))
}

/// The rows of a pitched roof nobody measured, over walls whose height is known: as a low
/// house's, up to four.
pub fn unmeasured_roof_rows(tags: &HashMap<String, String>, span: f64) -> Option<i32> {
    measured_eave(tags)?;
    let reach = ((span - 1.0) / 2.0).floor().max(1.0);
    measured_rise(tags)
        .is_none()
        .then(|| ((reach * 0.74) as i32).clamp(1, 4))
}

/// On a building whose walls Arnis colours as it colours an unmapped one: "house", or
/// "addition" on what is built on to another house and takes its colours.
pub const PLAIN_TAG: &str = "arnis:plain";

/// The wall of the building an element stands for is the register's "mursten" and nothing
/// better is known of it. A big block from 1990 on is not among them: it has a pale brick of
/// its own (`buildings::modern_brick`).
fn only_called_brick(tags: &HashMap<String, String>) -> bool {
    tags.get("building:material").is_some_and(|m| m == "brick")
        && modelled_wall(tags).is_none()
        && !crate::element_processing::buildings::modern_brick_block(tags)
        && ![MAPPED_WALL_TAG, "building:colour", "building:part"]
            .iter()
            .chain(&["historic", "heritage", "wikidata", "tourism"])
            .any(|key| tags.contains_key(*key))
        && !matches!(
            tags.get("building").map(String::as_str),
            None | Some("church" | "cathedral" | "chapel" | "castle" | "palace")
        )
}

/// What the colours of a house are drawn from: its address, so the houses of a block differ
/// and a house keeps its colour from map to map. A row built in one year along one street
/// draws as one.
fn colour_seed(tags: &HashMap<String, String>) -> Option<u64> {
    let address = tags.get("arnis:address")?;
    let year = tags.get("start_date").and_then(|d| d.get(..4));
    let row = matches!(
        tags.get("building").map(String::as_str),
        Some("terrace" | "semidetached_house" | "apartments")
    ) && year.is_some_and(|y| y >= "1930");
    // "Vesterhavsgade 42, 7680 Thyborøn" stands on Vesterhavsgade in 7680 Thyborøn.
    let key = if row {
        let (street, town) = address.split_once(',').unwrap_or((address, ""));
        let street = street.trim_end_matches(|c: char| !c.is_whitespace());
        format!("{street}{town} {}", year.unwrap_or_default())
    } else {
        address.clone()
    };
    // FNV-1a, stirred once more: two addresses differ in one digit.
    let hash = key.bytes().fold(0xCBF2_9CE4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3)
    });
    Some((hash ^ (hash >> 29)).wrapping_mul(0xBF58_476D_1CE4_E5B9) >> 8)
}

/// Leaves the colours of the houses the register calls brick to Arnis' own palette. The
/// register's "mursten" is what a wall is built of, not what it looks like: a rendered and
/// painted house is brick in it, and nine in ten houses of an old town are. Drawn as it says
/// every old town was red; on the oblique photos of 2025 one in three of 1,036 such houses in
/// Rønne and Slagelse is. Arnis' palette is the look Freddie wants in the older quarters, and
/// realistic colours in the new ones (12 December 2026).
///
/// Runs after `share_looks`: what is built on to a house draws from the house's address.
/// Returns how many buildings were left to the palette.
pub fn leave_colours_to_arnis(elements: &mut [ProcessedElement]) -> usize {
    let houses: HashMap<String, u64> = elements
        .iter()
        .filter(|e| matches!(e, ProcessedElement::Way(_)) && only_called_brick(e.tags()))
        .filter_map(|e| Some((e.id().to_string(), colour_seed(e.tags())?)))
        .collect();
    let mut plain = 0;
    for element in elements.iter_mut() {
        let (id, tags) = match element {
            ProcessedElement::Way(w) => (w.id.to_string(), &mut w.tags),
            ProcessedElement::Relation(r) => (r.id.to_string(), &mut r.tags),
            _ => continue,
        };
        if !only_called_brick(tags) {
            continue;
        }
        let house = tags.get(LOOK_TAG).filter(|&look| *look != id).cloned();
        // Built on to a house that keeps its own wall, it keeps that wall too.
        let seed = match &house {
            Some(house) => match houses.get(house) {
                Some(&seed) => Some(seed),
                None => continue,
            },
            None => colour_seed(tags),
        };
        if let Some(seed) = seed {
            tags.insert(LOOK_TAG.into(), seed.to_string());
        }
        let what = if house.is_some() { "addition" } else { "house" };
        tags.insert(PLAIN_TAG.into(), what.into());
        tags.remove("building:material");
        plain += 1;
    }
    plain
}

/// On a building whose wall material OpenStreetMap itself maps.
const MAPPED_WALL_TAG: &str = "arnis:mapped_wall";

/// Marks the buildings whose wall material is mapped, before the register lends its own.
fn mark_mapped_walls(elements: &mut [ProcessedElement]) {
    for element in elements {
        let tags = match element {
            ProcessedElement::Way(w) => &mut w.tags,
            ProcessedElement::Relation(r) => &mut r.tags,
            _ => continue,
        };
        if tags.contains_key("building:material") {
            tags.insert(MAPPED_WALL_TAG.into(), "yes".into());
        }
    }
}

/// Whether the register or the map roofs a building with thatch.
pub fn thatched(tags: &HashMap<String, String>) -> bool {
    tags.get("roof:material")
        .is_some_and(|m| matches!(m.as_str(), "thatch" | "straw" | "reed"))
}

/// The rows a measured roof rises above the row its eaves lie in, so that its top stands
/// where it was measured.
pub fn measured_roof_rows(tags: &HashMap<String, String>) -> Option<i32> {
    let top = (measured_eave(tags)? + measured_rise(tags)?).round() as i32;
    Some((top - measured_walls(tags)? - 1).max(1))
}

/// How the storeys the register counts lie in walls `walls` blocks tall: the rows of one
/// storey and the extra rows of the ground floor. Arnis lays a storey in three to five
/// rows and gives the ground floor two more; measured walls seldom hold that, since a
/// Danish storey is under three metres.
///
/// - A home's storeys are laid as low as they must be, the ground floor keeps what is
///   left over, up to its two rows, and a storey the walls cannot hold at all is left to
///   the roof, as the upper floor of a house of a storey and a half is.
/// - Anything else keeps the tall ground floor (`tall_ground`) and gives up a storey
///   where the walls do not hold them all: a shop's floor is the tall one in the street
///   too, and its windows, door and sign are drawn for it. At two rows a shop on Nytorv
///   stood with its ceiling at the top of its door.
pub fn storeys(walls: i32, levels: Option<f64>, tall_ground: bool) -> (i32, i32) {
    let mut count = levels
        .filter(|l| l.is_finite() && *l >= 1.0)
        .map_or((walls / 3).max(1), |l| l.floor() as i32);
    if tall_ground {
        // As many storeys as fit over the tall ground floor, each as tall as fits.
        for held in (1..=count).rev() {
            if let Some(cycle) = (3..=5).rev().find(|cycle| held * cycle + 2 <= walls) {
                return (cycle, 2);
            }
        }
    }
    loop {
        // The layout that fills the walls best; of two that fill them alike, the one with
        // the taller ground floor, which is Arnis' own.
        let best = (3..=5)
            .flat_map(|cycle| (0..=2).map(move |bonus| (cycle, bonus)))
            .filter(|(cycle, bonus)| count * cycle + bonus <= walls)
            .max_by_key(|(cycle, bonus)| (count * cycle + bonus, *bonus));
        match best {
            Some(layout) => return layout,
            None if count > 1 => count -= 1,
            None => return (3, 0),
        }
    }
}

/// The storey layout of a building with measured walls: see [`storeys`].
pub fn measured_storeys(tags: &HashMap<String, String>) -> Option<(i32, i32)> {
    let home = tags
        .get("building")
        .is_some_and(|kind| HOMES.contains(&kind.as_str()));
    Some(storeys(measured_walls(tags)?, counted_levels(tags), !home))
}

/// On a church tower the supplement adds as a building part: the church's GeoDanmark id,
/// and once the tower has found the building it stands in, that building's element id.
pub const TOWER_TAG: &str = "arnis:tower";
/// A tower stands in the building that holds at least this share of its footprint.
const TOWER_INSIDE: f64 = 0.5;
/// How far a church's outline may lie outside the corners its tower was surveyed at and
/// still be the tower's own wall, in metres: the two were drawn by different hands.
const TOWER_SLACK_M: f64 = 1.5;
/// How far out from a side of the tower the church is looked for, in metres, and the share
/// of that ground it fills where the church goes on from that side, as the nave does.
const TOWER_PROBE_M: f64 = 4.0;
const TOWER_JOINED: f64 = 0.5;
/// What a church hands its tower: what it is, and what its walls are made of.
const TOWER_INHERITS: [&str; 8] = [
    WALL_TAG,
    ROOF_COLOUR_TAG,
    "building:material",
    "building:colour",
    "building:facade:material",
    "roof:material",
    "roof:colour",
    "start_date",
];

/// On a taller block the supplement measured in a lower building (`danish_data/eaves.py`,
/// `high_part`) and adds as a part of it: the building's GeoDanmark id, and once the part has
/// found the building it stands in, that building's element id.
pub const HIGH_PART_TAG: &str = "arnis:high_part";
/// What a building hands its high part: what its walls are made of, when it was built, and
/// the block it was cut out of, which keeps its front calm. Not its roof covering, which the
/// register gives for the whole building, nor its storeys.
const HIGH_PART_INHERITS: [&str; 7] = [
    WALL_TAG,
    "building:material",
    PLAIN_TAG,
    "building:colour",
    "building:facade:material",
    "start_date",
    BLOCK_HOUSE_TAG,
];

/// The element whose measured wall and roof colours `element_id` wears: a church tower wears
/// its church's, a high part its building's, any other building its own.
pub fn colour_owner(element_id: u64, tags: &HashMap<String, String>) -> u64 {
    tags.get(TOWER_TAG)
        .or_else(|| tags.get(HIGH_PART_TAG))
        .and_then(|host| host.parse().ok())
        .unwrap_or(element_id)
}

/// For each building built in one with its neighbours, the one of them whose wall it
/// wears (`agree_on_walls`); None before a run has looked.
static WALL_OWNERS: std::sync::RwLock<Option<HashMap<u64, u64>>> = std::sync::RwLock::new(None);

/// The element whose measured wall colour `element_id` wears: a church tower its church's,
/// a house built in one with its neighbours the one they agreed on, any other its own.
pub fn wall_owner(element_id: u64, tags: &HashMap<String, String>) -> u64 {
    let own = colour_owner(element_id, tags);
    if own != element_id {
        return own;
    }
    WALL_OWNERS
        .read()
        .ok()
        .and_then(|owners| owners.as_ref()?.get(&element_id).copied())
        .unwrap_or(element_id)
}

/// Neighbours share at least this many blocks of wall.
const PARTY_WALL_BLOCKS: usize = 3;
/// And their eaves, where both were measured, stand within this of each other, in metres.
const SAME_EAVES_M: f64 = 1.0;

/// How many blocks of wall each two of `ways` share: those both outlines run through.
fn shared_walls(ways: &[&ProcessedWay]) -> HashMap<(usize, usize), usize> {
    walls_within(ways, 0)
}

/// The same, where the second outline may run up to `gap` blocks beside the first: two
/// outlines drawn on their own seldom meet in the same blocks.
fn walls_within(ways: &[&ProcessedWay], gap: i32) -> HashMap<(usize, usize), usize> {
    let mut on_cell: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
    for (i, way) in ways.iter().enumerate() {
        let mut cells: HashSet<(i32, i32)> = HashSet::new();
        for pair in way.nodes.windows(2) {
            for (x, _, z) in
                crate::bresenham::bresenham_line(pair[0].x, 0, pair[0].z, pair[1].x, 0, pair[1].z)
            {
                cells.insert((x, z));
            }
        }
        for cell in cells {
            on_cell.entry(cell).or_default().push(i);
        }
    }
    let mut shared: HashMap<(usize, usize), usize> = HashMap::new();
    for (&(x, z), on) in &on_cell {
        for &a in on {
            // Every other way with a wall here or beside here, once for this block.
            let near: HashSet<usize> = (-gap..=gap)
                .flat_map(|dx| (-gap..=gap).map(move |dz| (x + dx, z + dz)))
                .filter_map(|cell| on_cell.get(&cell))
                .flatten()
                .copied()
                .filter(|&b| b > a)
                .collect();
            for b in near {
                *shared.entry((a, b)).or_default() += 1;
            }
        }
    }
    shared
}

/// The first of the row `i` belongs to, in a list where each names an earlier one.
fn root(row: &mut [usize], mut i: usize) -> usize {
    while row[i] != i {
        row[i] = row[row[i]];
        i = row[i];
    }
    i
}

/// On a house and what is built on to it, under one address: the id of the house. The
/// building code draws their walls, roof and windows from one seed, so they match.
pub const LOOK_TAG: &str = "arnis:look";

/// The house a building looks like, where it is a part of one.
pub fn look_of(tags: &HashMap<String, String>) -> Option<u64> {
    tags.get(LOOK_TAG)?.parse().ok()
}

/// Gives a house and the buildings on to it at the same address one look. The register
/// keeps an extension, a wing or a lean-to as a building of its own; each drew its own brick
/// and its own tile, and one house stood as two. In central Rønne 518 pairs share an address
/// and a wall. What the register says an addition is made of stays; where it says nothing,
/// the house's walls and roof go on. Returns how many additions took their house's look.
pub fn share_looks(elements: &mut [ProcessedElement]) -> usize {
    let at: Vec<usize> = elements
        .iter()
        .enumerate()
        .filter(|(_, element)| {
            let tags = element.tags();
            matches!(element, ProcessedElement::Way(_))
                && tags.contains_key("arnis:address")
                && !tags.contains_key("building:part")
                && !matches!(
                    tags.get("building").map(String::as_str),
                    None | Some("greenhouse" | "carport" | "roof")
                )
        })
        .map(|(i, _)| i)
        .collect();
    let ways: Vec<&ProcessedWay> = at
        .iter()
        .filter_map(|&i| match &elements[i] {
            ProcessedElement::Way(way) => Some(way),
            _ => None,
        })
        .collect();
    let mut house: Vec<usize> = (0..ways.len()).collect();
    for (&(a, b), &blocks) in &walls_within(&ways, 1) {
        if blocks >= PARTY_WALL_BLOCKS
            && ways[a].tags.get("arnis:address") == ways[b].tags.get("arnis:address")
        {
            let (ra, rb) = (root(&mut house, a), root(&mut house, b));
            if ra != rb {
                house[ra.max(rb)] = ra.min(rb);
            }
        }
    }
    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..ways.len() {
        let r = root(&mut house, i);
        groups.entry(r).or_default().push(i);
    }
    let ground = |i: usize| Polygon::new(ring(ways[i]), vec![]).unsigned_area();
    let mut looks: Vec<(usize, Vec<(String, String)>)> = Vec::new();
    let mut additions = 0;
    for members in groups.into_values().filter(|members| members.len() > 1) {
        // The house is the one the register counts storeys in, the largest of them.
        let Some(&main) = members.iter().max_by(|&&a, &&b| {
            let lived_in = |i: usize| ways[i].tags.contains_key("building:levels");
            lived_in(a)
                .cmp(&lived_in(b))
                .then(ground(a).total_cmp(&ground(b)))
                .then(ways[b].id.cmp(&ways[a].id))
        }) else {
            continue;
        };
        let tags = &ways[main].tags;
        let block = tags.get(BLOCK_HOUSE_TAG);
        if block.is_none() {
            looks.push((at[main], vec![(LOOK_TAG.into(), ways[main].id.to_string())]));
        }
        for &i in members.iter().filter(|&&i| i != main) {
            let own = &ways[i].tags;
            // A house of a block looks like its block, and so does what is built on to it.
            let mut takes = vec![match block {
                Some(block) => (BLOCK_HOUSE_TAG.to_string(), block.clone()),
                None => (LOOK_TAG.to_string(), ways[main].id.to_string()),
            }];
            let flat = own.get("roof:shape").is_some_and(|shape| shape == "flat");
            for (key, wanted) in [("building:material", true), ("roof:material", !flat)] {
                if let Some(value) = tags.get(key).filter(|_| wanted && !own.contains_key(key)) {
                    takes.push((key.to_string(), value.clone()));
                }
            }
            looks.push((at[i], takes));
            additions += 1;
        }
    }
    for (i, takes) in looks {
        if let ProcessedElement::Way(way) = &mut elements[i] {
            way.tags.extend(takes);
        }
    }
    additions
}

/// What says two neighbours were built as one: the year, what they are made of, and
/// where the register counts them, their storeys.
fn built_as(tags: &HashMap<String, String>) -> Option<(String, String, Option<String>)> {
    if !tags.contains_key("building")
        || tags.contains_key("building:part")
        || tags.contains_key(TOWER_TAG)
    {
        return None;
    }
    let year: String = tags.get("start_date")?.chars().take(4).collect();
    let material = tags.get("building:material")?.clone();
    (year.len() == 4).then(|| (year, material, tags.get("building:levels").cloned()))
}

/// Lets the houses of one build agree on their wall. A block of flats is mapped, and
/// registered, a stairwell at a time, and each was read on its own: one in the sun came
/// out brick, the next, in the shade of a tree, grey, and the block stood striped.
/// Neighbours that share a wall, a year, a material, a storey count and their eaves were
/// built as one, and wear one wall: that of the reading most of them have, counted by
/// their ground, as its largest house measured it. A house the photos never saw takes it
/// too. Houses built at different times keep their own, so an old street keeps its
/// colours. `colour_of` gives a building's measured wall colour. Returns how many houses
/// took a neighbour's wall.
pub fn agree_on_walls(
    elements: &[ProcessedElement],
    colour_of: impl Fn(u64) -> Option<(u8, u8, u8)>,
) -> usize {
    struct House<'a> {
        id: u64,
        way: &'a ProcessedWay,
        built: (String, String, Option<String>),
        eave: Option<f64>,
    }
    let houses: Vec<House> = elements
        .iter()
        .filter_map(|element| {
            let ProcessedElement::Way(way) = element else {
                return None;
            };
            Some(House {
                id: way.id,
                way,
                built: built_as(&way.tags)?,
                eave: way.tags.get(EAVE_TAG).and_then(|e| e.parse().ok()),
            })
        })
        .collect();

    let shared = shared_walls(&houses.iter().map(|house| house.way).collect::<Vec<_>>());

    // Rows: neighbours built as one, joined up.
    let mut row: Vec<usize> = (0..houses.len()).collect();
    for (&(a, b), &blocks) in &shared {
        let (one, other) = (&houses[a], &houses[b]);
        let eaves_agree = match (one.eave, other.eave) {
            (Some(x), Some(y)) => (x - y).abs() <= SAME_EAVES_M,
            _ => true,
        };
        if blocks >= PARTY_WALL_BLOCKS && one.built == other.built && eaves_agree {
            let (ra, rb) = (root(&mut row, a), root(&mut row, b));
            if ra != rb {
                row[ra.max(rb)] = ra.min(rb);
            }
        }
    }
    let mut rows: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..houses.len() {
        let r = root(&mut row, i);
        rows.entry(r).or_default().push(i);
    }

    let mut owners: HashMap<u64, u64> = HashMap::new();
    for members in rows.values().filter(|members| members.len() > 1) {
        // Each measured house's reading, and the ground it stands for.
        let brick_built = matches!(
            houses[members[0]].built.1.as_str(),
            "brick" | "bricks" | "redbrick" | "clinker"
        );
        let read: Vec<(usize, FacadeWall, f64)> = members
            .iter()
            .filter_map(|&i| {
                let wall = facade_wall(colour_of(houses[i].id)?, brick_built);
                let ground = Polygon::new(ring(houses[i].way), vec![]).unsigned_area();
                Some((i, wall, ground))
            })
            .collect();
        // A reading that says nothing leaves the wall the house would have had, which on
        // a brick house is brick: it counts with the red brick.
        let family = |wall: FacadeWall| match wall {
            FacadeWall::RedBrick | FacadeWall::Unreadable => 0,
            FacadeWall::YellowBrick => 1,
            FacadeWall::Paint => 2,
        };
        let mut ground = [0.0f64; 3];
        for &(_, wall, area) in &read {
            ground[family(wall)] += area;
        }
        let Some(most) = (0..3)
            .filter(|&f| ground[f] > 0.0)
            .max_by(|&a, &b| ground[a].total_cmp(&ground[b]).then(b.cmp(&a)))
        else {
            continue;
        };
        // Its largest house, one that read plainly before one that said nothing.
        let Some(&(owner, ..)) = read
            .iter()
            .filter(|(_, wall, _)| family(*wall) == most)
            .max_by(|a, b| {
                (a.1 != FacadeWall::Unreadable)
                    .cmp(&(b.1 != FacadeWall::Unreadable))
                    .then(a.2.total_cmp(&b.2))
                    .then(houses[b.0].id.cmp(&houses[a.0].id))
            })
        else {
            continue;
        };
        for &i in members {
            if i != owner {
                owners.insert(houses[i].id, houses[owner].id);
            }
        }
    }
    let agreed = owners.len();
    if let Ok(mut kept) = WALL_OWNERS.write() {
        *kept = Some(owners);
    }
    agreed
}

/// Forgets what `agree_on_walls` settled: a run without measured walls has none.
pub fn forget_walls() {
    if let Ok(mut kept) = WALL_OWNERS.write() {
        *kept = None;
    }
}

/// The outward normal of each side of `ring`, which has no closing corner: side `i` runs
/// from corner `i` to the next.
fn outward(ring: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let n = ring.len();
    let doubled: f64 = (0..n)
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            a.0 * b.1 - b.0 * a.1
        })
        .sum();
    let turn = if doubled >= 0.0 { 1.0 } else { -1.0 };
    (0..n)
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            let (dx, dz) = (b.0 - a.0, b.1 - a.1);
            let length = dx.hypot(dz).max(1e-9);
            (turn * dz / length, -turn * dx / length)
        })
        .collect()
}

/// `ring`, without a closing corner, with side `i` moved `by[i]` outwards and its corners
/// kept sharp.
fn grown(ring: &[(f64, f64)], by: &[f64]) -> Vec<(f64, f64)> {
    let n = ring.len();
    let normals = outward(ring);
    (0..n)
        .map(|i| {
            let before = (i + n - 1) % n;
            let (n1, n2, d1, d2) = (normals[before], normals[i], by[before], by[i]);
            // The corner is where the two moved sides meet.
            let c = n1.0 * n2.0 + n1.1 * n2.1;
            let (a, b) = if 1.0 - c * c < 0.05 {
                ((d1 + d2) / 4.0, (d1 + d2) / 4.0)
            } else {
                ((d1 - c * d2) / (1.0 - c * c), (d2 - c * d1) / (1.0 - c * c))
            };
            (
                ring[i].0 + a * n1.0 + b * n2.0,
                ring[i].1 + a * n1.1 + b * n2.1,
            )
        })
        .collect()
}

/// The nodes of `outline` on the block grid, closed: a node of `old` where one stood on the
/// corner, so an entrance mapped on the outline stays, and a new one elsewhere.
fn outline_nodes(
    outline: &LineString<f64>,
    old: &[ProcessedNode],
    seed: u64,
) -> Option<Vec<ProcessedNode>> {
    let mut corners: Vec<(i32, i32)> = Vec::new();
    for c in outline.coords() {
        let corner = (c.x.round() as i32, c.y.round() as i32);
        if corners.last() != Some(&corner) {
            corners.push(corner);
        }
    }
    if corners.len() > 1 && corners.first() == corners.last() {
        corners.pop();
    }
    if corners.len() < 3 {
        return None;
    }
    let mut nodes: Vec<ProcessedNode> = corners
        .iter()
        .enumerate()
        .map(|(i, &(x, z))| {
            old.iter()
                .find(|n| n.x == x && n.z == z)
                .cloned()
                .unwrap_or_else(|| ProcessedNode {
                    id: (1 << 59)
                        | (seed
                            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                            .wrapping_add(i as u64)
                            .wrapping_mul(0xBF58_476D_1CE4_E5B9)
                            & ((1 << 59) - 1)),
                    tags: Default::default(),
                    x,
                    z,
                })
        })
        .collect();
    nodes.push(nodes[0].clone());
    Some(nodes)
}

/// The one polygon `shape` is, once slivers smaller than `sliver` are left out; None where
/// it is several pieces, or has a courtyard.
fn one_piece(shape: MultiPolygon<f64>, sliver: f64) -> Option<Polygon<f64>> {
    let mut pieces: Vec<Polygon<f64>> = shape
        .0
        .into_iter()
        .filter(|p| p.unsigned_area() >= sliver)
        .collect();
    if pieces.len() != 1 || !pieces[0].interiors().is_empty() {
        return None;
    }
    pieces.pop()
}

/// Stands each church tower in its church. The tower takes the church's walls, and where the
/// church is one outline, that outline steps aside: the tower gets the ground the outline
/// draws for it, and the church keeps the rest, so the nave's roof ends at the tower's wall
/// and does not run through it. Each tower is drawn right after its church. Returns how many
/// churches stepped aside.
fn attach_towers(
    elements: &mut Vec<ProcessedElement>,
    towers: Vec<ProcessedElement>,
    scale: f64,
) -> usize {
    attach_parts(elements, towers, scale, TOWER_TAG, &TOWER_INHERITS, true)
}

/// A building wider than this is no chimney, in square metres.
const CHIMNEY_M2: f64 = 250.0;

/// Arnis-DK: draws each chimney once. Amagerværket's two, of 151 m, are mapped as a
/// `building=chimney` and as a chimney node inside it, and the register has others as
/// buildings of their own. Arnis built the building, windows and all, and stood the whole
/// chimney on its roof: 300 m of it. A building that is the chimney goes, and the chimney
/// takes its width and, where none is mapped, its height; a `building=chimney` with no node
/// becomes a chimney. A house keeps the chimney on its roof. Returns how many buildings went.
pub fn draw_chimneys_once(elements: &mut Vec<ProcessedElement>, scale: f64) -> usize {
    let metres = |tags: &HashMap<String, String>, key: &str| {
        tags.get(key)
            .and_then(|v| v.trim().trim_end_matches('m').trim().parse::<f64>().ok())
            .filter(|m| m.is_finite() && *m > 0.0)
    };
    // H.C. Ørsted Værket's chimneys are mapped with an estimate, 110 m and 88, and stood 40.
    for element in elements.iter_mut() {
        if let ProcessedElement::Node(n) = element {
            if n.tags.get("man_made").is_some_and(|m| m == "chimney")
                && !n.tags.contains_key("height")
            {
                if let Some(estimate) = metres(&n.tags, "est_height") {
                    n.tags.insert("height".into(), format!("{estimate}"));
                }
            }
        }
    }
    let nodes: Vec<(usize, geo::Point<f64>, Option<f64>)> = elements
        .iter()
        .enumerate()
        .filter_map(|(i, element)| match element {
            ProcessedElement::Node(n) if n.tags.get("man_made").is_some_and(|m| m == "chimney") => {
                let at = geo::Point::new(f64::from(n.x), f64::from(n.z));
                Some((i, at, metres(&n.tags, "height")))
            }
            _ => None,
        })
        .collect();
    let mut gone: HashSet<usize> = HashSet::new();
    let mut widths: Vec<(usize, f64, Option<f64>)> = Vec::new();
    let mut become_chimneys: Vec<usize> = Vec::new();
    for (i, element) in elements.iter().enumerate() {
        let tags = element.tags();
        let Some(shape) = footprint(element) else {
            continue;
        };
        let area = shape.unsigned_area() / (scale * scale);
        if area > CHIMNEY_M2 || tags.contains_key("min_height") {
            continue;
        }
        let called_so = [("building", "chimney"), ("building:part", "chimney")]
            .iter()
            .chain(&[("man_made", "chimney")])
            .any(|(key, value)| tags.get(*key).is_some_and(|v| v == value));
        let tall = metres(tags, "height")
            .or_else(|| Some(metres(tags, EAVE_TAG)? + metres(tags, "roof:height").unwrap_or(0.0)));
        let node = nodes
            .iter()
            .find(|(_, at, _)| shape.contains(at) || (area < 12.0 && near(&shape, at, 3.0)));
        match node {
            Some(&(n, _, mapped)) => {
                // The building is the chimney where the map says so, where it is no larger
                // than a flue, or where it stands most of the way up to its top.
                let stands_as_high =
                    tall.is_some_and(|t| t >= 15.0 && mapped.is_none_or(|m| t >= 0.6 * m));
                let slender = tall.is_some_and(|t| t > 2.2 * area.sqrt());
                if called_so || area < 12.0 || (stands_as_high && slender) {
                    gone.insert(i);
                    widths.push((n, 2.0 * (area / std::f64::consts::PI).sqrt(), tall));
                }
            }
            None if called_so && tall.is_some_and(|t| t >= 10.0) => become_chimneys.push(i),
            None => {}
        }
    }
    for (n, width, tall) in widths {
        if let ProcessedElement::Node(node) = &mut elements[n] {
            if width >= 2.0 && !node.tags.contains_key("diameter") {
                node.tags.insert("diameter".into(), format!("{width:.1}"));
            }
            if let (false, Some(tall)) = (
                node.tags.contains_key("height"),
                tall.filter(|t| *t >= 10.0),
            ) {
                node.tags.insert("height".into(), format!("{tall:.1}"));
            }
        }
    }
    let turned = become_chimneys.len();
    for i in become_chimneys {
        let tall = metres(elements[i].tags(), "height").or_else(|| {
            let tags = elements[i].tags();
            Some(metres(tags, EAVE_TAG)? + metres(tags, "roof:height").unwrap_or(0.0))
        });
        let tags = match &mut elements[i] {
            ProcessedElement::Way(w) => &mut w.tags,
            ProcessedElement::Relation(r) => &mut r.tags,
            _ => continue,
        };
        tags.retain(|key, _| !key.starts_with("building") && !key.starts_with("roof:"));
        tags.insert("man_made".into(), "chimney".into());
        tags.extend(tall.map(|t| ("height".to_string(), format!("{t:.1}"))));
    }
    let removed = gone.len();
    let mut at = 0;
    elements.retain(|_| {
        at += 1;
        !gone.contains(&(at - 1))
    });
    removed + turned
}

/// Whether `at` lies within `reach` blocks of the box round `shape`.
fn near(shape: &MultiPolygon<f64>, at: &geo::Point<f64>, reach: f64) -> bool {
    shape.bounding_rect().is_some_and(|b| {
        (b.min().x - reach..=b.max().x + reach).contains(&at.x())
            && (b.min().y - reach..=b.max().y + reach).contains(&at.y())
    })
}

/// On a register building with a high part: its own eaves and the rise from there to the top
/// of that part, in metres, and its number in the register: "7.3+11.1@1026151974".
const WHOLE_ROOF_TAG: &str = "arnis:whole_roof";

/// Arnis-DK: gives a church one roof over nave and aisles. Its nave was measured as a high
/// part, and the aisles round it as a flat building: Sankt Mikkels Kirke in Slagelse, one
/// slope from 7 m to 18, stood with a white flat roof either side of a block. Only
/// OpenStreetMap knows a church, so it is done after the merge. A roof or height mapped there
/// wins. Returns the high parts that are left.
fn roof_churches_whole(
    elements: &mut [ProcessedElement],
    high_parts: Vec<ProcessedElement>,
) -> Vec<ProcessedElement> {
    let mut roofed: HashSet<String> = HashSet::new();
    for element in elements {
        let tags = match element {
            ProcessedElement::Way(w) => &mut w.tags,
            ProcessedElement::Relation(r) => &mut r.tags,
            _ => continue,
        };
        let church = matches!(
            tags.get("building").map(String::as_str),
            Some("church" | "cathedral" | "chapel")
        );
        let Some(whole) = tags.remove(WHOLE_ROOF_TAG).filter(|_| church) else {
            continue;
        };
        let Some(((eave, rise), id)) = whole
            .split_once('@')
            .and_then(|(roof, id)| Some((roof.split_once('+')?, id)))
        else {
            continue;
        };
        if tags.contains_key("height") || tags.get("roof:shape").is_some_and(|s| s != "flat") {
            continue;
        }
        tags.insert(EAVE_TAG.into(), eave.into());
        tags.insert("roof:height".into(), rise.into());
        tags.insert("roof:shape".into(), "gabled".into());
        roofed.insert(id.to_string());
    }
    high_parts
        .into_iter()
        .filter(|part| {
            !part
                .tags()
                .get(HIGH_PART_TAG)
                .is_some_and(|id| roofed.contains(id))
        })
        .collect()
}

/// Arnis-DK: as `attach_towers`, for the high parts the supplement measured in lower
/// buildings. A high part with no building under it is left out: it is a piece of one.
fn attach_high_parts(
    elements: &mut Vec<ProcessedElement>,
    parts: Vec<ProcessedElement>,
    scale: f64,
) -> usize {
    attach_parts(
        elements,
        parts,
        scale,
        HIGH_PART_TAG,
        &HIGH_PART_INHERITS,
        false,
    )
}

/// Arnis-DK: whether an OpenStreetMap `building:part` at least as tall as `part`, less
/// `MAPPED_PART_SLACK_M`, covers most of it.
fn mapped_as_part(
    elements: &[ProcessedElement],
    part: &ProcessedWay,
    surveyed: &Polygon<f64>,
    centre: geo::Coord<f64>,
) -> bool {
    let metres = |tags: &HashMap<String, String>| {
        tags.get("height")
            .and_then(|h| h.trim().trim_end_matches('m').trim().parse::<f64>().ok())
    };
    let Some(tall) = metres(&part.tags) else {
        return false;
    };
    let area = surveyed.unsigned_area();
    elements.iter().any(|element| {
        let ProcessedElement::Way(way) = element else {
            return false;
        };
        way.tags.contains_key("building:part")
            && metres(&way.tags).is_some_and(|h| h >= tall - MAPPED_PART_SLACK_M)
            && way.nodes.iter().any(|n| {
                (n.x as f64 - centre.x).abs() < 200.0 && (n.z as f64 - centre.y).abs() < 200.0
            })
            && footprint(element).is_some_and(|shape| {
                shape
                    .intersection(&MultiPolygon(vec![surveyed.clone()]))
                    .unsigned_area()
                    >= TOWER_INSIDE * area
            })
    })
}

/// A mapped part this much lower than a high part still stands for it, in metres.
const MAPPED_PART_SLACK_M: f64 = 2.0;

/// Puts each part (a church tower, a high part) beside the building it stands in, with
/// `tag` naming that building, the `inherits` the building hands it, and the building's
/// outline stepping aside for it. Returns how many outlines stepped aside.
fn attach_parts(
    elements: &mut Vec<ProcessedElement>,
    towers: Vec<ProcessedElement>,
    scale: f64,
    tag: &str,
    inherits: &[&str],
    keep_hostless: bool,
) -> usize {
    let mut stepped_aside = 0;
    let mut placed: Vec<(usize, ProcessedElement)> = Vec::new();
    for tower in towers {
        let ProcessedElement::Way(mut tower) = tower else {
            continue;
        };
        let surveyed = Polygon::new(ring(&tower), vec![]);
        let area = surveyed.unsigned_area();
        let Some(bounds) = surveyed.bounding_rect() else {
            continue;
        };
        // Arnis-DK: a high block OpenStreetMap already maps as a part of its own, as
        // Christiansborg's tower, would stand over it in the building's walls: the map has it.
        if tag == HIGH_PART_TAG && mapped_as_part(elements, &tower, &surveyed, bounds.center()) {
            continue;
        }
        // The building that holds most of the tower.
        let mut host: Option<(usize, f64)> = None;
        for (i, element) in elements.iter().enumerate() {
            if !element.tags().contains_key("building") {
                continue;
            }
            let near = match element {
                ProcessedElement::Way(w) => &w.nodes,
                ProcessedElement::Relation(r) => match r.members.first() {
                    Some(m) => &m.way.nodes,
                    None => continue,
                },
                _ => continue,
            };
            // A cheap look first: most buildings are nowhere near.
            if !near.iter().any(|n| {
                (n.x as f64 - bounds.center().x).abs() < 200.0
                    && (n.z as f64 - bounds.center().y).abs() < 200.0
            }) {
                continue;
            }
            let Some(shape) = footprint(element) else {
                continue;
            };
            let inside = shape
                .intersection(&MultiPolygon(vec![surveyed.clone()]))
                .unsigned_area();
            if inside >= TOWER_INSIDE * area && host.is_none_or(|(_, best)| inside > best) {
                host = Some((i, inside));
            }
        }
        let Some((at, _)) = host else {
            // A tower with no church under it stands as it was surveyed.
            if keep_hostless {
                placed.push((
                    elements.len().saturating_sub(1),
                    ProcessedElement::Way(tower),
                ));
            }
            continue;
        };
        let church = elements[at].tags();
        tower.tags.insert(tag.into(), elements[at].id().to_string());
        for key in ["building", "amenity", "historic", "heritage"] {
            if let Some(value) = church.get(key) {
                tower.tags.insert(
                    format!("{}{key}", osm_parser::OUTLINE_PREFIX),
                    value.clone(),
                );
            }
        }
        for &key in inherits {
            if let (Some(value), false) = (church.get(key), tower.tags.contains_key(key)) {
                tower.tags.insert(key.into(), value.clone());
            }
        }
        if let ProcessedElement::Way(way) = &mut elements[at] {
            let whole = Polygon::new(ring(way), vec![]);
            let mut corners: Vec<(f64, f64)> =
                surveyed.exterior().coords().map(|c| (c.x, c.y)).collect();
            corners.pop();
            // Where the church ends at a side of the tower, its outline within reach of that
            // side is the tower's own wall, so no strip of church is left standing round the
            // tower. Where the church goes on, the side stays where it was surveyed.
            let normals = outward(&corners);
            let slack: Vec<f64> = (0..corners.len())
                .map(|i| {
                    let (a, b) = (corners[i], corners[(i + 1) % corners.len()]);
                    let out = (
                        normals[i].0 * TOWER_PROBE_M * scale,
                        normals[i].1 * TOWER_PROBE_M * scale,
                    );
                    let beyond = Polygon::new(
                        LineString::from(vec![
                            a,
                            b,
                            (b.0 + out.0, b.1 + out.1),
                            (a.0 + out.0, a.1 + out.1),
                        ]),
                        vec![],
                    );
                    let joined = whole.intersection(&beyond).unsigned_area()
                        >= TOWER_JOINED * beyond.unsigned_area();
                    if joined {
                        0.0
                    } else {
                        TOWER_SLACK_M * scale
                    }
                })
                .collect();
            let reach = Polygon::new(LineString::from(grown(&corners, &slack)), vec![]);
            let ground = one_piece(
                whole
                    .intersection(&reach)
                    .union(&MultiPolygon(vec![surveyed.clone()])),
                0.1 * area,
            );
            let rest = ground
                .as_ref()
                .and_then(|ground| one_piece(whole.difference(ground), 0.25 * area));
            if let (Some(ground), Some(rest)) = (ground, rest) {
                let nodes = (
                    outline_nodes(ground.exterior(), &[], tower.id),
                    outline_nodes(rest.exterior(), &way.nodes, way.id),
                );
                if let (Some(of_tower), Some(of_church)) = nodes {
                    tower.nodes = of_tower;
                    way.nodes = of_church;
                    stepped_aside += 1;
                }
            }
        }
        placed.push((at, ProcessedElement::Way(tower)));
    }
    // From the back, so the places found above still hold.
    placed.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    for (at, tower) in placed {
        elements.insert((at + 1).min(elements.len()), tower);
    }
    stepped_aside
}

/// What a facade colour measured in the oblique photos says about a wall.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FacadeWall {
    /// Bare red brick.
    RedBrick,
    /// Bare yellow brick.
    YellowBrick,
    /// Paint or render in the measured colour.
    Paint,
    /// Glass, trees in front or deep shadow: no colour to go by.
    Unreadable,
}

/// Hue in degrees, saturation and value of an sRGB colour.
fn hsv((r, g, b): (u8, u8, u8)) -> (f32, f32, f32) {
    let (r, g, b) = (
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
    );
    let max = r.max(g).max(b);
    let delta = max - r.min(g).min(b);
    let hue = if delta == 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / delta).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    (hue, if max == 0.0 { 0.0 } else { delta / max }, max)
}

/// Reads a measured facade colour. A photo cannot tell brick from paint, so the colour
/// alone would turn every brick wall into a flat block of its tone: Slagelse's five
/// churches, all bare brick, came out in terracotta and yellow concrete.
///
/// - A strong red to orange-brown is bare brick on any building.
/// - A building the registers or OSM call brick (`brick_built`) keeps its brick unless
///   the photo plainly shows paint: a red to orange tone is red brick, a yellow one with
///   some colour to it is yellow brick, and white, cream, a faint pink at full brightness
///   or a strong yellow is paint or render.
/// - Green, blue, violet and near black are glass, trees or shadow, never a wall, except
///   a pale one, which is a light wall under the sky: lifted out of the shade, white
///   garages read pale blue. A dark grey reading of a brick building says nothing either,
///   and nor does a grey with a red tint: that is brick the sun washed out. A light grey
///   with no red in it is render: the pale yellow and white houses of a street in
///   Slagelse, seen in the shade, read so and were built as brick.
///
/// The limits were set on Slagelse, Odense and Aarhus once the photos were brought to
/// one light. Pale render used to read as yellow brick, which took a fifth to a third of
/// the brick-built houses; in Slagelse 11 per cent are left.
pub fn facade_wall(rgb: (u8, u8, u8), brick_built: bool) -> FacadeWall {
    let (hue, saturation, value) = hsv(rgb);
    let red = !(32.0..340.0).contains(&hue);
    let cool = (80.0..330.0).contains(&hue);
    if value < 0.30 {
        return FacadeWall::Unreadable;
    }
    if cool && saturation >= 0.12 {
        return if value >= 0.80 && saturation < 0.30 {
            FacadeWall::Paint
        } else {
            FacadeWall::Unreadable
        };
    }
    if saturation >= 0.35 && !(32.0..350.0).contains(&hue) {
        return FacadeWall::RedBrick;
    }
    if brick_built {
        if red && (saturation >= 0.16 || (saturation >= 0.12 && value < 0.86)) {
            return FacadeWall::RedBrick;
        }
        if !red && !cool && (0.26..0.55).contains(&saturation) {
            return FacadeWall::YellowBrick;
        }
        if saturation < 0.12 && (value < 0.60 || (red && saturation >= 0.06 && value < 0.80)) {
            return FacadeWall::Unreadable;
        }
    }
    FacadeWall::Paint
}

/// A painted wall's colour without the sky's tint: a pale blue, green or violet reading is a
/// light wall the sky lit, not a blue house, and is built in the grey of its brightness.
/// Lifted out of the shade, the white garages of a street in Slagelse read pale blue.
pub fn without_sky(rgb: (u8, u8, u8)) -> (u8, u8, u8) {
    let (hue, saturation, value) = hsv(rgb);
    if (80.0..330.0).contains(&hue) && saturation >= 0.05 {
        let grey = (value * 255.0).round() as u8;
        (grey, grey, grey)
    } else {
        rgb
    }
}

/// A light render: what a light grey reading of a brick house is built in.
pub const PALE_RENDER: (u8, u8, u8) = (238, 228, 200);

/// The colour a painted wall is built in: without the sky's tint (`without_sky`), and a
/// light grey on a brick house as light, warm render. Lifted out of the shade, the pale
/// yellow and white houses of a street in Slagelse read grey and were built in grey stone.
/// A white wall stays white.
pub fn painted(rgb: (u8, u8, u8), brick_built: bool) -> (u8, u8, u8) {
    let rgb = without_sky(rgb);
    let (_, saturation, value) = hsv(rgb);
    if brick_built && saturation < 0.12 && (0.60..0.86).contains(&value) {
        PALE_RENDER
    } else {
        rgb
    }
}

/// A dark colour with a tint: a roof in deep shade, lit by the sky alone. A black roof is
/// dark without a tint, and the very darkest pixels have no tint to speak of.
fn deep_shade(saturation: f32, value: f32) -> bool {
    (0.16..0.30).contains(&value) && saturation >= 0.25
}

/// Whether a roof colour measured from above can be a roof's own: not the green of a
/// tree that hangs over it, the violet a shadow turns into, nor the dark blue or brown
/// of a roof in deep shade.
pub fn roof_colour_reads(rgb: (u8, u8, u8)) -> bool {
    let (hue, saturation, value) = hsv(rgb);
    if value < 0.16 {
        return true;
    }
    // A dark roof with a faint tint is a dark roof; only a clear green or violet is not one.
    !deep_shade(saturation, value)
        && !(value >= 0.30
            && saturation >= 0.15
            && ((80.0..170.0).contains(&hue) || (260.0..330.0).contains(&hue)))
}

/// Whether a measured colour can be that of clay tile: a warm tone, or a dark one without
/// a tint, which is black tile. A tiled roof that measures grey or blue lies in the shade.
pub fn clay_tile_tone(rgb: (u8, u8, u8)) -> bool {
    let (hue, saturation, value) = hsv(rgb);
    if value < 0.30 {
        return saturation < 0.25;
    }
    saturation >= 0.15 && !(50.0..345.0).contains(&hue)
}

fn mark_block_house(house: &mut ProcessedElement, block: u64) {
    let tags = match house {
        ProcessedElement::Way(w) => &mut w.tags,
        ProcessedElement::Relation(r) => &mut r.tags,
        _ => return,
    };
    tags.insert(BLOCK_HOUSE_TAG.to_string(), block.to_string());
    // The houses of a block roll their roof alike, and a tiled one must not come out
    // flat: the register's covering says it is pitched, as a laser scan would.
    let hint = crate::survey::roofs::SHAPE_HINT;
    let pitched = tags
        .get("roof:material")
        .is_some_and(|m| PITCHED_ROOF_MATERIALS.contains(&m.as_str()));
    if pitched && !tags.contains_key("roof:shape") && !tags.contains_key(hint) {
        tags.insert(hint.to_string(), "gabled".to_string());
    }
}

fn inherit(house: &mut ProcessedElement, block: &ProcessedElement) {
    // Arnis-DK: a block the landmark table gave its walls and roofs (`danish_landmarks`) hands
    // them on over the register's: Fredensborg's white octagon stood in the register's brick.
    let curated = block
        .tags()
        .contains_key(crate::danish_landmarks::LANDMARK_TAG);
    let tags = match house {
        ProcessedElement::Way(w) => &mut w.tags,
        ProcessedElement::Relation(r) => &mut r.tags,
        _ => return,
    };
    for key in [
        "building:colour",
        "roof:colour",
        "building:material",
        "roof:material",
        "building:levels",
    ] {
        if let Some(value) = block.tags().get(key) {
            if curated && key != "building:levels" {
                tags.insert(key.to_string(), value.clone());
            } else {
                tags.entry(key.to_string()).or_insert_with(|| value.clone());
            }
        }
    }
    if tags.get("building").is_some_and(|v| v == "yes") {
        if let Some(value) = block.tags().get("building").filter(|v| v.as_str() != "yes") {
            tags.insert("building".into(), value.clone());
        }
    }
}

/// Adds only footprints without positive-area overlaps. Attribute enrichment is
/// limited to unambiguous one-to-one matches with IoU >= 0.6; OSM values win.
/// With `enrich` (the Danish register), an OSM block drawn as one outline over several
/// register houses is replaced by those houses (see [`BLOCK_MIN_HOUSES`]): otherwise a
/// whole street of old houses became one flat block.
fn merge(
    existing: &mut Vec<ProcessedElement>,
    incoming: Vec<ProcessedElement>,
    enrich: bool,
) -> (usize, usize, usize) {
    let mut index = Index::default();
    for (i, element) in existing.iter().enumerate() {
        if let Some(shape) = footprint(element) {
            index.insert(i, shape);
        }
    }
    let matches: Vec<_> = incoming
        .iter()
        .map(|element| {
            footprint(element).map(|p| {
                let overlaps = index.overlaps(&p);
                (p, overlaps)
            })
        })
        .collect();
    let mut uses: HashMap<usize, usize> = HashMap::new();
    for (_, overlaps) in matches.iter().flatten() {
        for (i, _) in overlaps {
            *uses.entry(*i).or_default() += 1;
        }
    }
    let (mut added, mut filled, mut skipped) = (0, 0, 0);
    // For each OSM building, the register building covering most of it and what was
    // measured of that one.
    let mut lent: HashMap<usize, Vec<Lent>> = HashMap::new();
    // And what each register building on it is made of, by the same shares.
    let mut made_of: HashMap<usize, [Vec<(f64, Option<String>)>; LENT_MATERIALS.len()]> =
        HashMap::new();
    let split = if enrich {
        blocks(existing, &incoming, &index, &matches)
    } else {
        HashMap::new()
    };
    let mut incoming: Vec<Option<ProcessedElement>> = incoming.into_iter().map(Some).collect();
    if !split.is_empty() {
        for &block in split.keys() {
            index.remove(block);
        }
        // The houses go in first, so nothing else claims their ground; a duplicate house
        // in the register is dropped like any other overlap.
        let mut houses = Index::default();
        let mut taken = 0;
        let mut order: Vec<_> = split.iter().collect();
        order.sort();
        for (&block, members) in order {
            for &j in members {
                let shape = matches[j].as_ref().unwrap().0.clone();
                let mut element = incoming[j].take().unwrap();
                if !houses.overlaps(&shape).is_empty() {
                    skipped += 1;
                    continue;
                }
                inherit(&mut element, &existing[block]);
                mark_block_house(&mut element, existing[block].id());
                houses.insert(existing.len(), shape.clone());
                index.insert(existing.len(), shape);
                existing.push(element);
                added += 1;
                taken += 1;
            }
        }
        println!(
            "Danish buildings: {} OSM blocks drawn as one outline gave way to {taken} register houses",
            split.len()
        );
    }
    for (element, matched) in incoming.into_iter().zip(matches) {
        let (Some(element), Some((shape, overlaps))) = (element, matched) else {
            continue;
        };
        let overlaps: Vec<_> = overlaps
            .into_iter()
            .filter(|(i, _)| !split.contains_key(i))
            .collect();
        if overlaps.is_empty() && index.overlaps(&shape).is_empty() {
            index.insert(existing.len(), shape);
            existing.push(element);
            added += 1;
        } else {
            skipped += 1;
            if enrich {
                let area = shape.unsigned_area();
                for &(i, iou) in &overlaps {
                    let Some(other) = index.shapes.get(&i).map(Area::unsigned_area) else {
                        continue;
                    };
                    // The share of the OSM building this one covers, from their overlap
                    // as a share of the two together.
                    let covered = iou * (area + other) / (1.0 + iou) / other;
                    if element.tags().contains_key(EAVE_TAG) {
                        lent.entry(i).or_default().push((
                            covered,
                            MEASURED.map(|key| element.tags().get(key).cloned()),
                        ));
                    }
                    let materials = made_of.entry(i).or_default();
                    for (shares, key) in materials.iter_mut().zip(LENT_MATERIALS) {
                        shares.push((covered, element.tags().get(key).cloned()));
                    }
                }
            }
            if enrich && overlaps.len() == 1 {
                let (i, iou) = overlaps[0];
                if iou < 0.6 || uses[&i] != 1 || existing[i].tags().contains_key("building:part") {
                    continue;
                }
                let tags = match &mut existing[i] {
                    ProcessedElement::Way(w) => &mut w.tags,
                    ProcessedElement::Relation(r) => &mut r.tags,
                    _ => continue,
                };
                let mut changed = false;
                for key in [
                    "building:levels",
                    "building:material",
                    "roof:material",
                    "start_date",
                    "addr:housenumber",
                    "arnis:geodanmark_id",
                    "arnis:bbr_id",
                    "arnis:dar_id",
                    "arnis:address",
                ] {
                    if let Some(value) = element.tags().get(key) {
                        if takes_from_register(tags, key) {
                            tags.insert(key.into(), value.clone());
                            changed = true;
                        }
                    }
                }
                if tags.get("building").is_some_and(|v| v == "yes") {
                    if let Some(value) = element
                        .tags()
                        .get("building")
                        .filter(|v| v.as_str() != "yes")
                    {
                        tags.insert("building".into(), value.clone());
                        changed = true;
                    }
                }
                filled += usize::from(changed);
            }
        }
    }
    // What was measured joins as one. A height OSM maps stays as mapped, and a part keeps
    // its place in its building. So does a roof's shape, over the eaves that were measured: in
    // Thyborøn every house is mapped `gabled`, and left to the generator for it they stood
    // three to ten metres too tall.
    for (i, lent) in lent {
        if split.contains_key(&i) {
            continue;
        }
        let Some(measured) = lent_measurement(lent) else {
            continue;
        };
        let tags = match &mut existing[i] {
            ProcessedElement::Way(w) => &mut w.tags,
            ProcessedElement::Relation(r) => &mut r.tags,
            _ => continue,
        };
        if ["height", "roof:height", "building:part", EAVE_TAG]
            .iter()
            .any(|key| tags.contains_key(*key))
        {
            continue;
        }
        let [eave, rise, shape, whole] = measured;
        let Some(eave) = eave else { continue };
        tags.insert(EAVE_TAG.into(), eave);
        tags.extend(whole.map(|w| (WHOLE_ROOF_TAG.to_string(), w)));
        match tags.get("roof:shape").map(String::as_str) {
            None => {
                tags.extend(rise.map(|r| ("roof:height".to_string(), r)));
                tags.extend(shape.map(|s| ("roof:shape".to_string(), s)));
            }
            Some("flat") => {}
            // Mapped with a slope the laser saw little of: as low a one as there is.
            Some(_) => {
                tags.insert("roof:height".into(), rise.unwrap_or_else(|| "1.0".into()));
            }
        }
    }
    // So does what the building is made of, where OSM does not say.
    for (i, materials) in made_of {
        if split.contains_key(&i) {
            continue;
        }
        let tags = match &mut existing[i] {
            ProcessedElement::Way(w) => &mut w.tags,
            ProcessedElement::Relation(r) => &mut r.tags,
            _ => continue,
        };
        if tags.contains_key("building:part") {
            continue;
        }
        for (shares, key) in materials.iter().zip(LENT_MATERIALS) {
            if takes_from_register(tags, key) {
                if let Some(value) = most_of(shares) {
                    tags.insert(key.into(), value);
                }
            }
        }
    }
    if !split.is_empty() {
        let mut position = 0;
        existing.retain(|_| {
            let keep = !split.contains_key(&position);
            position += 1;
            keep
        });
    }
    (added, filled, skipped)
}

pub fn apply(
    elements: &mut Vec<ProcessedElement>,
    args: &Args,
    bbox: LLBBox,
) -> Result<(), String> {
    // Before the register lends its walls, so a landmark's colour keeps its brick off.
    let landmarks = crate::danish_landmarks::apply(elements);
    if !landmarks.is_empty() {
        println!("Danish landmarks: {}", landmarks.join(", "));
    }
    let grounds = crate::danish_landmarks::added_grounds(elements);
    if !grounds.is_empty() {
        println!("Danish landmark grounds added: {}", grounds.len());
        elements.extend(grounds);
    }
    let pylons = crate::danish_landmarks::added_pylons(args, bbox);
    if !pylons.is_empty() {
        println!("Danish bridge pylons added: {}", pylons.len());
        elements.extend(pylons);
    }
    let Some(path) = &args.danish_buildings else {
        return Ok(());
    };
    if args.skip_objects() {
        return Ok(());
    }
    let file = std::fs::File::open(path).map_err(|e| format!("Danish building input: {e}"))?;
    let value: serde_json::Value = serde_json::from_reader(std::io::BufReader::new(file))
        .map_err(|e| format!("Invalid Danish building JSON: {e}"))?;
    if value["arnis_dk"]["schema"] != "arnis-dk.buildings/1" {
        return Err(
            "Use danish_data/prepare.py to create an arnis-dk.buildings/1 supplement".into(),
        );
    }
    let bounds: [f64; 4] = serde_json::from_value(value["arnis_dk"]["bbox"].clone())
        .map_err(|_| "Danish supplement is missing its preparation bbox")?;
    let coverage = LLBBox::new(bounds[0], bounds[1], bounds[2], bounds[3])?;
    let epsilon = 1e-9;
    if bbox.min().lat() < coverage.min().lat() - epsilon
        || bbox.min().lng() < coverage.min().lng() - epsilon
        || bbox.max().lat() > coverage.max().lat() + epsilon
        || bbox.max().lng() > coverage.max().lng() + epsilon
    {
        return Err(
            "Prepare a Danish building supplement covering the entire selected bbox".into(),
        );
    }
    let raw: osm_parser::OsmData = serde_json::from_value(value).map_err(|e| e.to_string())?;
    let (incoming, ..) = osm_parser::parse_osm_data(
        raw,
        bbox,
        args.debug,
        &crate::projection::ProjectionSpec::from_args(args),
    );
    let identities: HashSet<_> = elements.iter().map(|e| (e.kind(), e.id())).collect();
    if incoming
        .iter()
        .any(|e| identities.contains(&(e.kind(), e.id())))
    {
        return Err("Danish supplement has an ID collision with existing OSM data".into());
    }
    // Real hedges and scrub join as they are; the merge only takes building footprints.
    let (greenery, incoming): (Vec<_>, Vec<_>) = incoming
        .into_iter()
        .partition(|e| e.tags().contains_key("arnis:hedge"));
    // So do church towers: a tower is a part of the church it stands in, and the merge
    // would leave it out as one more outline over that church.
    let (towers, incoming): (Vec<_>, Vec<_>) = incoming
        .into_iter()
        .partition(|e| e.tags().contains_key(TOWER_TAG));
    // And the high blocks measured in lower buildings, for the same reason.
    let (high_parts, incoming): (Vec<_>, Vec<_>) = incoming
        .into_iter()
        .partition(|e| e.tags().contains_key(HIGH_PART_TAG));
    mark_mapped_walls(elements);
    let (added, filled, skipped) = merge(elements, incoming, true);
    let high_parts = roof_churches_whole(elements, high_parts);
    let chimneys = draw_chimneys_once(elements, args.scale);
    if chimneys > 0 {
        println!("Danish chimneys: {chimneys} mapped as buildings too are drawn once");
    }
    println!("Danish buildings: {added} added, {filled} enriched, {skipped} overlapping footprints omitted");
    let (measured, by_storeys, left) = level_the_unmeasured(elements, args.scale);
    println!("Danish heights: {measured} buildings as measured or mapped, {by_storeys} homes and sheds by their storeys, {left} left to the generator");
    let additions = share_looks(elements);
    println!("Danish additions: {additions} look like the house they are built on to");
    let plain = leave_colours_to_arnis(elements);
    println!("Danish walls: {plain} houses the register calls brick take Arnis' own colours");
    if !greenery.is_empty() {
        println!("Danish hedges and scrub: {}", greenery.len());
        elements.extend(greenery);
    }
    if !towers.is_empty() {
        let count = towers.len();
        let stepped_aside = attach_towers(elements, towers, args.scale);
        println!("Danish church towers: {count}, {stepped_aside} with the church's outline stepping aside");
    }
    if !high_parts.is_empty() {
        let count = high_parts.len();
        let stepped_aside = attach_high_parts(elements, high_parts, args.scale);
        println!("Danish high parts: {count}, {stepped_aside} with the building's outline stepping aside");
    }
    Ok(())
}

/// Includes multipolygon courtyards in the overlap check, unlike the upstream
/// centroid/bounding-box filter. Used when a Danish supplement is enabled.
pub fn merge_overture(elements: &mut Vec<ProcessedElement>, incoming: Vec<ProcessedElement>) {
    merge(elements, incoming, false);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm_parser::{ProcessedMember, ProcessedNode, ProcessedRelation};
    use std::sync::Arc;

    fn building(id: u64, x: i32, z: i32, size: i32) -> ProcessedElement {
        rect(id, x, z, size, size)
    }

    /// Rønne: a house, the wing on to it and the shed across the yard, all one address, and
    /// the neighbour wall to wall with another.
    #[test]
    fn what_is_built_on_to_a_house_looks_like_it() {
        let at = |mut e: ProcessedElement, address: &str, more: &[(&str, &str)]| {
            if let ProcessedElement::Way(w) = &mut e {
                w.tags.insert("arnis:address".into(), address.into());
                w.tags.extend(tags_of(more));
            }
            e
        };
        let house = [
            ("building:levels", "1"),
            ("building:material", "brick"),
            ("roof:material", "roof_tiles"),
        ];
        let mut elements = vec![
            at(rect(1, 0, 0, 6, 8), "Vej 1", &[]),
            at(rect(2, 6, 0, 10, 8), "Vej 1", &house),
            at(rect(3, 30, 0, 5, 5), "Vej 1", &[]),
            at(rect(4, 16, 0, 10, 8), "Vej 3", &house),
            at(
                // Drawn on its own, a block off the house.
                rect(5, 6, 9, 5, 5),
                "Vej 1",
                &[("building:material", "wood"), ("roof:shape", "flat")],
            ),
        ];
        assert_eq!(share_looks(&mut elements), 2);
        let look = |i: usize| look_of(elements[i].tags());
        assert_eq!(
            [0, 1, 2, 3, 4].map(look),
            [Some(2), Some(2), None, None, Some(2)]
        );
        let tag = |i: usize, key: &str| elements[i].tags().get(key).cloned();
        assert_eq!(tag(0, "building:material").as_deref(), Some("brick"));
        assert_eq!(tag(0, "roof:material").as_deref(), Some("roof_tiles"));
        // What the register says of an addition stays, and a flat one takes no tile.
        assert_eq!(tag(4, "building:material").as_deref(), Some("wood"));
        assert_eq!(tag(4, "roof:material"), None);
        // On to a house that was cut out of a block, it looks like the block.
        for e in &mut elements {
            if let ProcessedElement::Way(w) = e {
                w.tags.remove(LOOK_TAG);
            }
        }
        mark_block_house(&mut elements[1], 77);
        share_looks(&mut elements);
        assert_eq!(
            [0, 1, 2].map(|i: usize| block_of(elements[i].tags())),
            [Some(77), Some(77), None]
        );
        assert!(elements.iter().all(|e| look_of(e.tags()).is_none()));
    }

    fn rect(id: u64, x: i32, z: i32, w: i32, h: i32) -> ProcessedElement {
        ProcessedElement::Way(ProcessedWay {
            id,
            tags: HashMap::from([("building".into(), "yes".into())]),
            nodes: [(x, z), (x + w, z), (x + w, z + h), (x, z + h), (x, z)]
                .into_iter()
                .map(|(x, z)| ProcessedNode {
                    id: 0,
                    x,
                    z,
                    tags: Default::default(),
                })
                .collect(),
        })
    }

    /// A church of one outline: a nave of 30 by 12 with a tower of 10 by 10 at its west end.
    fn church(id: u64) -> ProcessedElement {
        let corners = [
            (10, 0),
            (40, 0),
            (40, 12),
            (10, 12),
            (10, 11),
            (0, 11),
            (0, 1),
            (10, 1),
            (10, 0),
        ];
        ProcessedElement::Way(ProcessedWay {
            id,
            tags: HashMap::from([
                ("building".into(), "church".into()),
                ("building:material".into(), "brick".into()),
            ]),
            nodes: corners
                .into_iter()
                .enumerate()
                .map(|(i, (x, z))| ProcessedNode {
                    id: 100 + (i as u64 % 8),
                    x,
                    z,
                    tags: Default::default(),
                })
                .collect(),
        })
    }

    fn tower(id: u64, x: i32, z: i32, size: i32) -> ProcessedElement {
        let mut tower = rect(id, x, z, size, size);
        if let ProcessedElement::Way(w) = &mut tower {
            w.tags = HashMap::from([
                ("building:part".into(), "bell_tower".into()),
                (TOWER_TAG.into(), "a-geodanmark-id".into()),
            ]);
        }
        tower
    }

    fn bounds(element: &ProcessedElement) -> (i32, i32, i32, i32) {
        let ProcessedElement::Way(w) = element else {
            panic!("a way")
        };
        let (xs, zs) = (w.nodes.iter().map(|n| n.x), w.nodes.iter().map(|n| n.z));
        (
            xs.clone().min().unwrap(),
            zs.clone().min().unwrap(),
            xs.max().unwrap(),
            zs.max().unwrap(),
        )
    }

    #[test]
    fn a_church_steps_aside_for_its_tower() {
        // The tower was surveyed a block inside the outline the church is mapped with.
        let mut elements = vec![
            building(5, 100, 100, 10),
            church(1),
            building(6, 200, 200, 10),
        ];
        assert_eq!(
            attach_towers(&mut elements, vec![tower(9, 1, 2, 8)], 1.0),
            1
        );
        assert_eq!(
            elements.iter().map(|e| e.id()).collect::<Vec<_>>(),
            [5, 1, 9, 6],
            "drawn right after its church"
        );
        // The tower takes the ground the outline draws for it, and stops where the nave begins.
        assert_eq!(bounds(&elements[2]), (0, 1, 9, 11));
        assert_eq!(bounds(&elements[1]), (9, 0, 40, 12));
        let (ProcessedElement::Way(nave), ProcessedElement::Way(part)) =
            (&elements[1], &elements[2])
        else {
            panic!("ways")
        };
        assert_eq!(
            nave.nodes.first().map(|n| (n.x, n.z)),
            nave.nodes.last().map(|n| (n.x, n.z))
        );
        assert!(
            nave.nodes
                .iter()
                .any(|n| n.id == 101 && (n.x, n.z) == (40, 0)),
            "old corners keep their nodes"
        );
        assert_eq!(part.tags[TOWER_TAG], "1");
        assert_eq!(part.tags["arnis:outline:building"], "church");
        assert_eq!(part.tags["building:material"], "brick");
        assert_eq!(colour_owner(part.id, &part.tags), 1);
        assert_eq!(colour_owner(nave.id, &nave.tags), 1);
    }

    #[test]
    fn a_tower_in_the_middle_of_its_church_leaves_the_outline_whole() {
        let mut elements = vec![church(1)];
        let before = bounds(&elements[0]);
        assert_eq!(
            attach_towers(&mut elements, vec![tower(9, 20, 3, 6)], 1.0),
            0
        );
        assert_eq!(bounds(&elements[0]), before);
        assert_eq!(bounds(&elements[1]), (20, 3, 26, 9));
        assert_eq!(elements[1].tags()[TOWER_TAG], "1");
        // And one with no building under it stands as it was surveyed.
        let mut elements = vec![building(5, 100, 100, 10)];
        assert_eq!(
            attach_towers(&mut elements, vec![tower(9, 0, 0, 8)], 1.0),
            0
        );
        assert_eq!(elements[1].tags()[TOWER_TAG], "a-geodanmark-id");
        assert_eq!(colour_owner(9, elements[1].tags()), 9);
    }

    /// Nytorv 9A, Slagelse: a front of four storeys at 14 m along the square, measured in a
    /// hall of shops at 8 m.
    #[test]
    fn a_hall_steps_aside_for_its_high_front() {
        let mut hall = rect(1, 0, 0, 40, 30);
        if let ProcessedElement::Way(w) = &mut hall {
            w.tags = tags_of(&[
                ("building", "retail"),
                ("building:material", "concrete"),
                ("roof:material", "roof_tiles"),
                ("building:levels", "4"),
                (BLOCK_HOUSE_TAG, "77"),
            ]);
        }
        let mut front = rect(9, 0, 20, 40, 10);
        if let ProcessedElement::Way(w) = &mut front {
            w.tags = tags_of(&[
                ("building:part", "retail"),
                (HIGH_PART_TAG, "1201222584"),
                ("height", "20.2"),
                ("roof:shape", "mansard"),
                ("roof:height", "6.4"),
            ]);
        }
        let mut elements = vec![hall];
        assert_eq!(
            attach_high_parts(&mut elements, vec![front.clone()], 1.0),
            1
        );
        assert_eq!(bounds(&elements[0]), (0, 0, 40, 20));
        assert_eq!(bounds(&elements[1]), (0, 20, 40, 30));
        let part = elements[1].tags();
        assert_eq!(part[HIGH_PART_TAG], "1");
        assert_eq!(part["building:material"], "concrete");
        assert_eq!(part[BLOCK_HOUSE_TAG], "77");
        assert!(!part.contains_key("roof:material") && !part.contains_key("building:levels"));
        assert_eq!(colour_owner(9, part), 1);
        // One with no building under it is left out.
        let mut elements = vec![building(5, 100, 100, 10)];
        assert_eq!(attach_high_parts(&mut elements, vec![front], 1.0), 0);
        assert_eq!(elements.len(), 1);
    }

    /// Christiansborg: the register measures the tower's base as a high block of the palace,
    /// but OpenStreetMap maps the tower in parts of its own, which it would stand over in the
    /// palace's brick.
    #[test]
    fn a_high_block_mapped_as_a_part_is_left_to_the_map() {
        let mut palace = rect(1, 0, 0, 60, 60);
        if let ProcessedElement::Way(w) = &mut palace {
            w.tags = tags_of(&[("building", "palace"), ("building:material", "brick")]);
        }
        let mut tower = rect(2, 20, 20, 20, 20);
        if let ProcessedElement::Way(w) = &mut tower {
            w.tags = tags_of(&[("building:part", "yes"), ("height", "52.4")]);
        }
        let mut base = rect(9, 21, 21, 18, 18);
        if let ProcessedElement::Way(w) = &mut base {
            w.tags = tags_of(&[
                ("building:part", "office"),
                (HIGH_PART_TAG, "1064714542"),
                ("height", "39.2"),
            ]);
        }
        let mut elements = vec![palace, tower];
        assert_eq!(attach_high_parts(&mut elements, vec![base.clone()], 1.0), 0);
        assert_eq!(elements.len(), 2);
        // A mapped part well under the high block leaves it be.
        if let ProcessedElement::Way(w) = &mut elements[1] {
            w.tags.insert("height".into(), "20".into());
        }
        attach_high_parts(&mut elements, vec![base], 1.0);
        assert_eq!(elements.len(), 3);
    }

    /// Fredensborg: the octagon's halves give way to register houses in brick under tile; the
    /// landmark table's white plaster and slate win. A plain block's tags do not.
    #[test]
    fn a_curated_block_hands_its_walls_over_the_registers() {
        let house = || {
            let mut h = rect(9, 0, 0, 10, 10);
            if let ProcessedElement::Way(w) = &mut h {
                w.tags = tags_of(&[
                    ("building", "yes"),
                    ("building:material", "brick"),
                    ("roof:material", "roof_tiles"),
                ]);
            }
            h
        };
        let mut block = rect(1, 0, 0, 40, 10);
        if let ProcessedElement::Way(w) = &mut block {
            w.tags = tags_of(&[
                ("building", "yes"),
                ("building:material", "plaster"),
                ("roof:material", "slate"),
                (
                    crate::danish_landmarks::LANDMARK_TAG,
                    "Fredensborg Slot, oktogonen",
                ),
            ]);
        }
        let mut h = house();
        inherit(&mut h, &block);
        assert_eq!(h.tags()["building:material"], "plaster");
        assert_eq!(h.tags()["roof:material"], "slate");
        if let ProcessedElement::Way(w) = &mut block {
            w.tags.remove(crate::danish_landmarks::LANDMARK_TAG);
        }
        let mut h = house();
        inherit(&mut h, &block);
        assert_eq!(h.tags()["building:material"], "brick");
        assert_eq!(h.tags()["roof:material"], "roof_tiles");
    }

    fn tags_of(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn houses_built_as_one_agree_on_their_wall() {
        // Four stairwells of one block of flats, built in 1935 in brick, and a house from
        // 1890 at its end. The photos read two stairwells as red brick, one as white (the
        // sun washed it out) and never saw the fourth.
        let stairwell = |id, x, year: &str| {
            let mut b = rect(id, x, 0, 10, 12);
            if let ProcessedElement::Way(way) = &mut b {
                way.tags.insert("start_date".into(), year.into());
                way.tags.insert("building:material".into(), "brick".into());
                way.tags.insert("building:levels".into(), "4".into());
            }
            b
        };
        let block = vec![
            stairwell(1, 0, "1935"),
            stairwell(2, 10, "1935"),
            stairwell(3, 20, "1935"),
            stairwell(4, 30, "1935"),
            stairwell(5, 40, "1890"),
        ];
        let colour = |id: u64| match id {
            1 => Some((205, 150, 130)),
            2 => Some((236, 234, 228)),
            3 => Some((198, 140, 120)),
            5 => Some((240, 238, 232)),
            _ => None,
        };
        assert_eq!(agree_on_walls(&block, colour), 3);
        let none = HashMap::new();
        // The largest of those read as brick is the first of the two alike: the lower id.
        assert_eq!(wall_owner(1, &none), 1);
        assert_eq!(
            wall_owner(2, &none),
            1,
            "the washed-out stairwell is brick like its block"
        );
        assert_eq!(wall_owner(3, &none), 1);
        assert_eq!(wall_owner(4, &none), 1, "and so is the one no photo saw");
        assert_eq!(
            wall_owner(5, &none),
            5,
            "a house of another year keeps its white wall"
        );
        // A church tower still wears its church's wall.
        assert_eq!(wall_owner(9, &tags_of(&[(TOWER_TAG, "7")])), 7);
        // Mostly white, a block is white: its one stairwell in the shade does not turn it.
        let white = |id: u64| match id {
            1 | 2 | 4 => Some((238, 236, 230)),
            3 => Some((120, 110, 150)),
            _ => None,
        };
        assert_eq!(agree_on_walls(&block[..4], white), 3);
        assert_eq!(wall_owner(3, &none), 1);
        // Nothing measured, nothing agreed; and a later run forgets the earlier one's rows.
        assert_eq!(agree_on_walls(&block, |_| None), 0);
        assert_eq!(wall_owner(2, &none), 2);
        forget_walls();
    }

    #[test]
    fn measured_walls_hold_the_storeys_the_register_counts() {
        // Arnis' own layout where the walls hold it: three rows a storey, two more below.
        assert_eq!(storeys(5, Some(1.0), false), (3, 2));
        assert_eq!(storeys(8, Some(2.0), false), (3, 2));
        // A Danish house: eaves at 3 m, or at 6 m over two storeys.
        assert_eq!(storeys(3, Some(1.0), false), (3, 0));
        assert_eq!(storeys(6, Some(2.0), false), (3, 0));
        assert_eq!(storeys(7, Some(2.0), false), (3, 1));
        // Tall storeys take a taller row count before the ground floor grows.
        assert_eq!(storeys(9, Some(2.0), false), (4, 1));
        assert_eq!(storeys(12, Some(3.0), false), (4, 0));
        // A storey and a half: the walls hold one storey, the roof the other.
        assert_eq!(storeys(4, Some(2.0), false), (3, 1));
        assert_eq!(storeys(11, Some(4.0), false), (3, 2));
        // No count: as many three-row storeys as fit.
        assert_eq!(storeys(9, None, false), (3, 0));
        assert_eq!(storeys(3, None, false), (3, 0));
        // A shop keeps its tall ground floor: the corner of Nytorv, three storeys with
        // eaves at 9 m, shows two; walls that hold all of them lay them as tall as fits.
        assert_eq!(storeys(9, Some(3.0), true), (3, 2));
        assert_eq!(storeys(14, Some(3.0), true), (4, 2));
        assert_eq!(storeys(11, Some(3.0), true), (3, 2));
        assert_eq!(storeys(5, Some(2.0), true), (3, 2));
        // Walls too low for a tall ground floor at all are laid as a home's.
        assert_eq!(storeys(4, Some(1.0), true), (3, 1));
        let shop = tags_of(&[
            (EAVE_TAG, "9.2"),
            ("building:levels", "3"),
            ("building", "retail"),
        ]);
        let flats = tags_of(&[
            (EAVE_TAG, "9.2"),
            ("building:levels", "3"),
            ("building", "apartments"),
        ]);
        assert_eq!(measured_storeys(&shop), Some((3, 2)));
        assert_eq!(measured_storeys(&flats), Some((3, 0)));

        let tags = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        assert_eq!(measured_walls(&tags(&[(EAVE_TAG, "5.8")])), Some(6));
        assert_eq!(
            measured_storeys(&tags(&[
                (EAVE_TAG, "5.8"),
                ("building:levels", "2"),
                ("building", "house")
            ])),
            Some((3, 0))
        );
        // A house with its eaves at 2.9 m and its ridge 4.6 m over them: three rows of
        // wall, the row the eaves lie in, and four more to a top 8 blocks up.
        let house = tags(&[
            (EAVE_TAG, "2.9"),
            ("roof:height", "4.6"),
            ("building:levels", "1"),
        ]);
        assert_eq!(
            (measured_walls(&house), measured_roof_rows(&house)),
            (Some(3), Some(4))
        );
        assert_eq!(measured_rise(&house), Some(4.6));
        // Its roof is a low gable by its span; a block of flats keeps the one measured.
        assert!(low_house(&house));
        let rows = |span: f64| low_roof_rows(&house, span);
        assert_eq!(
            [4.0, 6.0, 7.0, 9.0, 11.0, 16.0].map(rows),
            [1, 1, 2, 2, 3, 3].map(Some)
        );
        let barely = tags(&[(EAVE_TAG, "2.9"), ("roof:height", "1.6")]);
        assert_eq!(low_roof_rows(&barely, 16.0), Some(1));
        assert!(!low_house(&tags(&[
            (EAVE_TAG, "9.8"),
            ("roof:height", "4.4")
        ])));
        assert!(!low_house(&tags(&[
            (EAVE_TAG, "3.0"),
            ("roof:shape", "flat")
        ])));
        // A thatched house of one storey keeps its measured roof: Sønderho, eaves at 2.4 m
        // and thatch rising 4.5 m over them, is three rows of wall and a roof to 7 blocks.
        let thatched_house = tags(&[
            (EAVE_TAG, "2.4"),
            ("roof:height", "4.5"),
            ("roof:material", "thatch"),
            ("building:levels", "1"),
        ]);
        assert!(!low_house(&thatched_house));
        assert_eq!(
            (
                measured_walls(&thatched_house),
                measured_roof_rows(&thatched_house)
            ),
            (Some(3), Some(3))
        );
        // A flat roof's deck lies on the walls: a garage stays three rows, a block of
        // three storeys measured at 10.2 m is nine rows and its deck.
        let flat = |eave: &str, levels: &str| {
            tags(&[
                (EAVE_TAG, eave),
                ("roof:shape", "flat"),
                ("building:levels", levels),
            ])
        };
        assert_eq!(measured_walls(&flat("2.6", "1")), Some(3));
        assert_eq!(measured_walls(&flat("10.2", "3")), Some(9));
        assert_eq!(measured_walls(&flat("9.1", "3")), Some(9));
        assert_eq!(measured_rise(&flat("9.1", "3")), None);
        assert_eq!(measured_roof_rows(&flat("9.1", "3")), None);
        // A mapped height says more than the eaves, and a part keeps its place.
        assert_eq!(
            measured_walls(&tags(&[(EAVE_TAG, "5.8"), ("height", "9")])),
            None
        );
        assert_eq!(
            measured_walls(&tags(&[(EAVE_TAG, "5.8"), ("building:part", "yes")])),
            None
        );
        assert_eq!(measured_walls(&tags(&[(EAVE_TAG, "0.2")])), None);
        assert_eq!(measured_storeys(&tags(&[("building:levels", "2")])), None);
    }

    /// Amagerværket: a building=chimney with the chimney's node in it.
    #[test]
    fn a_chimney_mapped_as_a_building_too_is_drawn_once() {
        let tagged = |mut e: ProcessedElement, tags: &[(&str, &str)]| {
            if let ProcessedElement::Way(w) = &mut e {
                w.tags
                    .extend(tags.iter().map(|(k, v)| (k.to_string(), v.to_string())));
            }
            e
        };
        let chimney = |x: i32, z: i32, height: Option<&str>| {
            let mut tags = HashMap::from([("man_made".to_string(), "chimney".to_string())]);
            tags.extend(height.map(|h| ("height".to_string(), h.to_string())));
            ProcessedElement::Node(ProcessedNode {
                id: 900 + x as u64,
                tags: tags.into(),
                x,
                z,
            })
        };
        let mut town = vec![
            tagged(
                building(1, 0, 0, 10),
                &[("building", "chimney"), ("height", "151")],
            ),
            chimney(5, 5, Some("153")),
            // The register's own building for a chimney nobody gave a height.
            tagged(
                building(2, 100, 0, 8),
                &[("building", "yes"), (EAVE_TAG, "79.7")],
            ),
            chimney(104, 4, None),
            // A house with a chimney on its roof, and a works with one in it.
            tagged(
                building(3, 200, 0, 10),
                &[("building", "house"), (EAVE_TAG, "3.0")],
            ),
            chimney(205, 5, None),
            tagged(
                building(4, 300, 0, 40),
                &[("building", "industrial"), (EAVE_TAG, "20.0")],
            ),
            chimney(320, 20, Some("60")),
            chimney(360, 5, None),
            // One mapped as a building alone.
            tagged(
                building(5, 400, 0, 6),
                &[("building", "chimney"), ("height", "45")],
            ),
        ];
        if let ProcessedElement::Node(n) = &mut town[8] {
            n.tags.insert("est_height".into(), "110 m".into());
        }
        assert_eq!(draw_chimneys_once(&mut town, 1.0), 3);
        let buildings: Vec<u64> = town
            .iter()
            .filter(|e| e.tags().contains_key("building"))
            .map(|e| e.id())
            .collect();
        assert_eq!(buildings, [3, 4], "the house and the works stay");
        let at = |x: i32| {
            town.iter()
                .find(|e| matches!(e, ProcessedElement::Node(n) if n.x == x))
                .unwrap()
                .tags()
        };
        assert_eq!(at(5)["height"], "153");
        assert_eq!(at(5)["diameter"], "11.3");
        assert_eq!(at(104)["height"], "79.7");
        assert!(!at(205).contains_key("diameter"));
        assert_eq!(at(360)["height"], "110");
        let alone = town.last().unwrap().tags();
        assert_eq!(
            (&*alone["man_made"], &*alone["height"]),
            ("chimney", "45.0")
        );
    }

    /// Sankt Mikkels Kirke, Slagelse: a nave measured as a high part over flat aisles.
    #[test]
    fn a_church_has_one_roof_over_nave_and_aisles() {
        let tagged = |mut e: ProcessedElement, tags: &[(&str, &str)]| {
            if let ProcessedElement::Way(w) = &mut e {
                w.tags
                    .extend(tags.iter().map(|(k, v)| (k.to_string(), v.to_string())));
            }
            e
        };
        let built = |kind: &str| {
            let mut elements = vec![tagged(building(1, 0, 0, 20), &[("building", kind)])];
            let measured = tagged(
                building(2, 0, 0, 20),
                &[
                    (EAVE_TAG, "10.4"),
                    ("roof:shape", "flat"),
                    (WHOLE_ROOF_TAG, "7.3+11.1@77"),
                ],
            );
            merge(&mut elements, vec![measured], true);
            let nave = tagged(
                building(3, 5, 5, 8),
                &[(HIGH_PART_TAG, "77"), ("height", "18.4")],
            );
            let left = roof_churches_whole(&mut elements, vec![nave]).len();
            let tag = |key: &str| elements[0].tags().get(key).cloned().unwrap_or_default();
            (left, tag(EAVE_TAG), tag("roof:shape"), tag("roof:height"))
        };
        let of = |left, a: &str, b: &str, c: &str| (left, a.into(), b.into(), c.into());
        assert_eq!(built("church"), of(0, "7.3", "gabled", "11.1"));
        assert_eq!(built("school"), of(1, "10.4", "flat", ""));
    }

    #[test]
    fn houses_called_brick_take_arnis_colours_by_their_address() {
        let house = |id, tags: &[(&str, &str)]| {
            let mut b = building(id, 100 * id as i32, 0, 10);
            if let ProcessedElement::Way(w) = &mut b {
                w.tags.insert("building:material".into(), "brick".into());
                w.tags
                    .extend(tags.iter().map(|(k, v)| (k.to_string(), v.to_string())));
            }
            b
        };
        let at = |id, kind: &str, address: &str, year: &str| {
            house(
                id,
                &[
                    ("building", kind),
                    ("arnis:address", address),
                    ("start_date", year),
                ],
            )
        };
        let mut town = vec![
            at(1, "house", "Bredgade 1, 7680 Thyborøn", "1890"),
            at(2, "house", "Bredgade 3, 7680 Thyborøn", "1890"),
            // Built on to number 1, as `share_looks` leaves it.
            house(3, &[("building", "yes"), (LOOK_TAG, "1")]),
            at(4, "terrace", "Havnevej 2, 7680 Thyborøn", "1950"),
            at(5, "terrace", "Havnevej 4, 7680 Thyborøn", "1950"),
            // Known for more than brick, or not a house of the older town.
            house(6, &[("building:colour", "white")]),
            house(7, &[(MAPPED_WALL_TAG, "yes")]),
            house(8, &[("building", "church")]),
            house(9, &[("heritage", "2")]),
            house(10, &[("start_date", "2008"), ("building:levels", "5")]),
            // Built on to the white one.
            house(11, &[(LOOK_TAG, "6")]),
        ];
        assert_eq!(leave_colours_to_arnis(&mut town), 5);
        let tag = |i: usize, key: &str| town[i].tags().get(key).map(String::as_str);
        for i in 0..5 {
            assert_eq!(tag(i, "building:material"), None, "{i}");
        }
        for i in 5..11 {
            assert_eq!(tag(i, "building:material"), Some("brick"), "{i}");
            assert_eq!(tag(i, PLAIN_TAG), None, "{i}");
        }
        assert_ne!(tag(0, LOOK_TAG), tag(1, LOOK_TAG), "neighbours differ");
        assert_eq!(tag(0, LOOK_TAG), tag(2, LOOK_TAG), "an addition matches");
        assert_eq!(tag(2, PLAIN_TAG), Some("addition"));
        assert_eq!(tag(3, LOOK_TAG), tag(4, LOOK_TAG), "a row is one");
        assert_eq!(tag(10, LOOK_TAG), Some("6"));
    }

    #[test]
    fn a_modelled_colour_joins_an_osm_building_and_keeps_its_wall_from_the_palette() {
        let with = |id, tags: &[(&str, &str)]| {
            let mut b = building(id, 0, 0, 10);
            if let ProcessedElement::Way(w) = &mut b {
                w.tags.extend(tags_of(tags));
            }
            b
        };
        let joined = |osm: &[(&str, &str)], wall: &str| {
            let mut elements = vec![with(1, osm)];
            let register = with(
                2,
                &[
                    ("building:material", "brick"),
                    ("arnis:address", "Bredgade 1, 7680 Thyborøn"),
                    (WALL_TAG, wall),
                    (ROOF_COLOUR_TAG, "#c86e3c"),
                ],
            );
            merge(&mut elements, vec![register], true);
            let plain = leave_colours_to_arnis(&mut elements);
            (elements.remove(0).tags().clone(), plain)
        };
        let (tags, plain) = joined(&[], "#f5f4f0");
        assert_eq!(plain, 0, "a known colour is not drawn by lot");
        assert_eq!(
            modelled_wall(&tags),
            Some((FacadeWall::Paint, (245, 244, 240)))
        );
        assert_eq!(modelled_roof(&tags), Some((200, 110, 60)));
        let (tags, _) = joined(&[], "red");
        assert_eq!(
            modelled_wall(&tags).map(|w| w.0),
            Some(FacadeWall::RedBrick)
        );
        // What OpenStreetMap says of the wall goes before the photos.
        let (tags, _) = joined(&[("building:colour", "white")], "red");
        assert_eq!(modelled_wall(&tags), None);
        let (tags, _) = joined(&[(MAPPED_WALL_TAG, "yes")], "red");
        assert_eq!(modelled_wall(&tags), None);
        assert_eq!(modelled_wall(&tags_of(&[(WALL_TAG, "nonsense")])), None);
    }

    #[test]
    fn a_measured_height_joins_an_osm_building_unless_it_maps_its_own() {
        let measured = |id| {
            let mut dk = building(id, 0, 0, 10);
            if let ProcessedElement::Way(w) = &mut dk {
                w.tags.insert(EAVE_TAG.into(), "3.1".into());
                w.tags.insert("roof:height".into(), "3.6".into());
            }
            dk
        };
        let mut elements = vec![building(1, 0, 0, 10)];
        merge(&mut elements, vec![measured(2)], true);
        assert_eq!(elements[0].tags()[EAVE_TAG], "3.1");
        assert_eq!(elements[0].tags()["roof:height"], "3.6");
        // A mapped shape of roof stays, over walls as tall as they were measured; a mapped
        // height says it all.
        let mapped = |key: &str, value: &str| {
            let mut osm = building(1, 0, 0, 10);
            if let ProcessedElement::Way(w) = &mut osm {
                w.tags.insert(key.into(), value.into());
            }
            let mut elements = vec![osm];
            merge(&mut elements, vec![measured(2)], true);
            elements.remove(0).tags().clone()
        };
        let gabled = mapped("roof:shape", "gabled");
        assert_eq!(
            [
                &gabled["roof:shape"],
                &gabled[EAVE_TAG],
                &gabled["roof:height"]
            ],
            ["gabled", "3.1", "3.6"]
        );
        let flat = mapped("roof:shape", "flat");
        assert_eq!([&flat["roof:shape"], &flat[EAVE_TAG]], ["flat", "3.1"]);
        assert!(!flat.contains_key("roof:height"));
        assert!(!mapped("height", "9").contains_key(EAVE_TAG));

        // A house mapped as one outline with its carport: the house covers most of it and
        // lends it its measurement; the carport, a fifth of it, does not.
        let measured_rect = |id, x, w, eave: &str| {
            let mut dk = rect(id, x, 0, w, 10);
            if let ProcessedElement::Way(way) = &mut dk {
                way.tags.insert(EAVE_TAG.into(), eave.into());
            }
            dk
        };
        let mut elements = vec![rect(1, 0, 0, 15, 10)];
        merge(
            &mut elements,
            vec![
                measured_rect(2, 12, 3, "2.4"),
                measured_rect(3, 0, 12, "5.9"),
            ],
            true,
        );
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].tags()[EAVE_TAG], "5.9");
        // A building nobody measured stands at three metres a storey, like its neighbours, and
        // at one storey if nobody counted them. A hall, whose one storey may be any height, is
        // left to the generator, and so is a large building nobody knows anything of.
        let kind = |id, kind: &str, levels: &str| {
            let mut b = building(id, 100 * id as i32, 0, 10);
            if let ProcessedElement::Way(way) = &mut b {
                way.tags.insert("building".into(), kind.into());
                way.tags.insert("building:levels".into(), levels.into());
            }
            b
        };
        let mut town = vec![
            elements.remove(0),
            kind(7, "house", "2"),
            kind(8, "industrial", "1"),
            building(9, 900, 0, 4),
            building(10, 1000, 0, 12),
            building(11, 1100, 0, 30),
            rect(12, 1200, 0, 5, 5),
        ];
        if let ProcessedElement::Way(way) = &mut town[6] {
            way.tags.insert("building:levels".into(), "8".into());
        }
        assert_eq!(level_the_unmeasured(&mut town, 1.0), (1, 4, 2));
        assert_eq!(town[1].tags()[EAVE_TAG], "6.0");
        assert!(!town[2].tags().contains_key(EAVE_TAG));
        assert_eq!(
            town[3].tags()[EAVE_TAG],
            "2.5",
            "an untyped building of 16 m2 is a shed"
        );
        assert_eq!(town[4].tags()[EAVE_TAG], "3.5");
        assert!(!town[5].tags().contains_key(EAVE_TAG));
        assert_eq!(
            town[6].tags()[EAVE_TAG],
            "2.5",
            "a shed with the eight storeys of its property"
        );
        // What a house is made of comes with it: the outline of house and carport is brick
        // like the house, and one whose halves differ takes neither.
        let made = |id, x, w, material: &str| {
            let mut dk = rect(id, x, 0, w, 10);
            if let ProcessedElement::Way(way) = &mut dk {
                way.tags.insert("building:material".into(), material.into());
            }
            dk
        };
        let mut elements = vec![rect(1, 0, 0, 15, 10)];
        merge(
            &mut elements,
            vec![made(2, 12, 3, "wood"), made(3, 0, 12, "brick")],
            true,
        );
        assert_eq!(elements[0].tags()["building:material"], "brick");
        let mut elements = vec![rect(1, 0, 0, 20, 10)];
        merge(
            &mut elements,
            vec![made(2, 0, 9, "wood"), made(3, 11, 9, "brick")],
            true,
        );
        assert!(!elements[0].tags().contains_key("building:material"));
        let mut elements = vec![rect(1, 0, 0, 20, 10)];
        merge(
            &mut elements,
            vec![made(2, 0, 9, "brick"), made(3, 11, 9, "brick")],
            true,
        );
        assert_eq!(elements[0].tags()["building:material"], "brick");
        // Two houses mapped as one outline, neither most of it: it takes the one in the
        // middle by height, counted by the ground each covers. (Three would split it.)
        let mut elements = vec![rect(1, 0, 0, 30, 10)];
        merge(
            &mut elements,
            vec![
                measured_rect(2, 0, 12, "3.0"),
                measured_rect(3, 12, 14, "6.1"),
            ],
            true,
        );
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].tags()[EAVE_TAG], "6.1");
        // Measured buildings under a fifth of an outline say nothing of the rest.
        let mut elements = vec![rect(1, 0, 0, 30, 10)];
        merge(&mut elements, vec![measured_rect(2, 0, 6, "3.0")], true);
        assert!(!elements[0].tags().contains_key(EAVE_TAG));
    }

    #[test]
    fn overlap_is_enriched_once_and_osm_material_wins() {
        let mut osm = building(1, 0, 0, 10);
        let mut dk = building(2, 0, 0, 10);
        if let ProcessedElement::Way(w) = &mut osm {
            w.tags.insert("building:material".into(), "wood".into());
        }
        if let ProcessedElement::Way(w) = &mut dk {
            w.tags.insert("building:material".into(), "brick".into());
            w.tags.insert("building:levels".into(), "2".into());
        }
        let mut elements = vec![osm];
        assert_eq!(merge(&mut elements, vec![dk.clone()], true), (0, 1, 1));
        assert_eq!(merge(&mut elements, vec![dk], true), (0, 0, 1));
        assert_eq!(elements[0].tags()["building:material"], "wood");
        assert_eq!(elements[0].tags()["building:levels"], "2");
        assert_eq!(elements.len(), 1);
    }

    /// Thorvaldsens Museum, Copenhagen: mapped ochre, brick in the register.
    #[test]
    fn a_mapped_wall_colour_takes_no_brick_from_the_register() {
        let museum = tag(building(1, 0, 0, 10), "building:colour", "#cb976e");
        let mut dk = building(2, 0, 0, 10);
        if let ProcessedElement::Way(w) = &mut dk {
            w.tags.insert("building:material".into(), "brick".into());
            w.tags.insert("start_date".into(), "1848".into());
        }
        let mut elements = vec![museum];
        merge(&mut elements, vec![dk.clone()], true);
        assert!(!elements[0].tags().contains_key("building:material"));
        assert_eq!(elements[0].tags()["start_date"], "1848");
        // Half of it covered, as by a row of register houses: the same.
        let mut elements = vec![tag(rect(1, 0, 0, 20, 10), "building:colour", "#cb976e")];
        merge(&mut elements, vec![dk], true);
        assert!(!elements[0].tags().contains_key("building:material"));
    }

    #[test]
    fn adjacent_buildings_survive_but_duplicate_inputs_do_not() {
        let mut elements = vec![building(1, 0, 0, 10)];
        assert_eq!(
            merge(
                &mut elements,
                vec![building(2, 10, 0, 10), building(3, 10, 0, 10)],
                true
            ),
            (1, 0, 1)
        );
    }

    #[test]
    fn ambiguous_matches_do_not_copy_metadata() {
        let mut elements = vec![building(1, 0, 0, 10)];
        let mut one = building(2, 0, 0, 10);
        if let ProcessedElement::Way(w) = &mut one {
            w.tags.insert("building:levels".into(), "3".into());
        }
        merge(&mut elements, vec![one, building(3, 0, 0, 10)], true);
        assert!(!elements[0].tags().contains_key("building:levels"));
    }

    #[test]
    fn contained_addresses_do_not_assign_one_buildings_style_to_a_whole_row() {
        let mut one = building(2, 0, 0, 10);
        let mut two = building(3, 10, 0, 10);
        for (element, address) in [
            (&mut one, "Testvej 1, 4200 Slagelse"),
            (&mut two, "Testvej 3, 4200 Slagelse"),
        ] {
            if let ProcessedElement::Way(w) = element {
                w.tags.extend(HashMap::from([
                    ("arnis:address".into(), address.into()),
                    ("building:material".into(), "brick".into()),
                ]));
            }
        }
        let mut elements = vec![building(1, 0, 0, 20)];
        merge(&mut elements, vec![one.clone(), two.clone()], true);
        assert!(!elements[0].tags().contains_key("arnis:address"));
        // What both are made of, and half the row with them, the row is made of too.
        assert_eq!(elements[0].tags()["building:material"], "brick");
        // One house's material alone is not the row's.
        if let ProcessedElement::Way(w) = &mut two {
            w.tags.insert("building:material".into(), "wood".into());
        }
        let mut elements = vec![building(1, 0, 0, 20)];
        merge(&mut elements, vec![one, two], true);
        assert!(!elements[0].tags().contains_key("building:material"));
    }

    fn tag(mut element: ProcessedElement, key: &str, value: &str) -> ProcessedElement {
        if let ProcessedElement::Way(w) = &mut element {
            w.tags.insert(key.into(), value.into());
        }
        element
    }

    fn ids(elements: &[ProcessedElement]) -> Vec<u64> {
        let mut ids: Vec<_> = elements.iter().map(|e| e.id()).collect();
        ids.sort();
        ids
    }

    fn courtyard_block(id: u64) -> ProcessedElement {
        let ProcessedElement::Way(outer) = building(id * 100, 0, 0, 30) else {
            unreachable!()
        };
        let ProcessedElement::Way(inner) = building(id * 100 + 1, 10, 10, 10) else {
            unreachable!()
        };
        ProcessedElement::Relation(ProcessedRelation {
            id,
            tags: HashMap::from([
                ("building".into(), "apartments".into()),
                ("building:colour".into(), "yellow".into()),
            ]),
            members: vec![
                ProcessedMember {
                    role: ProcessedMemberRole::Outer,
                    way: Arc::new(outer),
                },
                ProcessedMember {
                    role: ProcessedMemberRole::Inner,
                    way: Arc::new(inner),
                },
            ],
        })
    }

    #[test]
    fn a_block_drawn_as_one_outline_gives_way_to_its_register_houses() {
        let block = tag(
            tag(rect(1, 0, 0, 30, 10), "building", "apartments"),
            "building:colour",
            "red",
        );
        let houses = vec![
            tag(rect(2, 0, 0, 10, 10), "building:levels", "3"),
            rect(3, 10, 0, 10, 10),
            tag(rect(4, 20, 0, 10, 10), "building", "house"),
        ];
        let mut elements = vec![block];
        assert_eq!(merge(&mut elements, houses, true), (3, 0, 0));
        assert_eq!(ids(&elements), [2, 3, 4], "the block itself is gone");
        let by_id = |id| elements.iter().find(|e| e.id() == id).unwrap().tags();
        assert!(elements
            .iter()
            .all(|e| e.tags()["building:colour"] == "red"));
        assert_eq!(by_id(2)["building:levels"], "3");
        assert_eq!(by_id(3)["building"], "apartments");
        assert_eq!(
            by_id(4)["building"],
            "house",
            "the register's own type wins"
        );
        // Each house says which block it was cut out of, and keeps a calm front.
        assert!(elements.iter().all(|e| block_of(e.tags()) == Some(1)));
        assert!(calm_front(by_id(2), 100_000, 1.0));
    }

    #[test]
    fn a_tiled_house_of_a_block_is_hinted_a_pitched_roof() {
        let block = tag(rect(1, 0, 0, 30, 10), "building", "apartments");
        let houses = vec![
            tag(rect(2, 0, 0, 10, 10), "roof:material", "roof_tiles"),
            tag(rect(3, 10, 0, 10, 10), "roof:material", "tar_paper"),
            tag(
                tag(rect(4, 20, 0, 10, 10), "roof:material", "roof_tiles"),
                "roof:shape",
                "flat",
            ),
        ];
        let mut elements = vec![block];
        merge(&mut elements, houses, true);
        let hint = |id| {
            elements
                .iter()
                .find(|e| e.id() == id)
                .unwrap()
                .tags()
                .get(crate::survey::roofs::SHAPE_HINT)
                .cloned()
        };
        assert_eq!(hint(2).as_deref(), Some("gabled"));
        assert_eq!(hint(3), None, "felt covers flat roofs too");
        assert_eq!(hint(4), None, "a mapped shape stands");
    }

    #[test]
    fn a_register_house_is_known_by_its_ids() {
        let tags = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        assert!(is_register_house(&tags(&[
            ("building", "apartments"),
            ("arnis:bbr_id", "b")
        ])));
        assert!(is_register_house(&tags(&[
            ("building", "yes"),
            ("arnis:geodanmark_id", "g")
        ])));
        assert!(!is_register_house(&tags(&[("building", "apartments")])));
    }

    #[test]
    fn a_light_grey_brick_house_is_built_in_light_render() {
        assert_eq!(painted((202, 202, 202), true), PALE_RENDER);
        assert_eq!(
            painted((195, 202, 185), true),
            PALE_RENDER,
            "greyed by the sky first"
        );
        assert_eq!(
            painted((228, 228, 228), true),
            (228, 228, 228),
            "white stays white"
        );
        assert_eq!(
            painted((202, 202, 202), false),
            (202, 202, 202),
            "concrete stays grey"
        );
        assert_eq!(
            painted((240, 220, 180), true),
            (240, 220, 180),
            "cream stays cream"
        );
    }

    #[test]
    fn a_painted_wall_loses_the_sky_tint() {
        assert_eq!(without_sky((192, 212, 228)), (228, 228, 228));
        assert_eq!(
            without_sky((240, 220, 180)),
            (240, 220, 180),
            "cream stays cream"
        );
        assert_eq!(without_sky((250, 250, 250)), (250, 250, 250));
    }

    #[test]
    fn a_measured_facade_colour_keeps_brick_where_the_wall_is_brick() {
        use FacadeWall::*;
        // Slagelse's churches as the photos measured them: brick, with no material tag.
        for church in [
            (214, 144, 90),
            (171, 125, 94),
            (196, 119, 64),
            (228, 162, 124),
            (242, 164, 96),
        ] {
            assert_eq!(facade_wall(church, false), RedBrick, "{church:?}");
        }
        // Sunlit brick reads pale: brick only where the building is known to be brick.
        assert_eq!(facade_wall((233, 204, 178), true), RedBrick);
        assert_eq!(facade_wall((233, 204, 178), false), Paint);
        for yellow in [(192, 166, 130), (229, 193, 136), (230, 209, 148)] {
            assert_eq!(facade_wall(yellow, true), YellowBrick, "{yellow:?}");
            assert_eq!(facade_wall(yellow, false), Paint, "{yellow:?}");
        }
        // Cream render is paint, not yellow brick: Nytorv's pale fronts in Slagelse.
        for cream in [
            (220, 212, 190),
            (209, 194, 169),
            (222, 209, 168),
            (227, 227, 188),
        ] {
            assert_eq!(facade_wall(cream, true), Paint, "{cream:?}");
        }
        // Teglværksgade in Aarhus, red brick the low sun washed out: brick still.
        for washed in [
            (210, 168, 154),
            (203, 182, 176),
            (195, 164, 164),
            (234, 199, 183),
        ] {
            assert_eq!(facade_wall(washed, true), RedBrick, "{washed:?}");
        }
        // A faint pink at full brightness is a white wall, and so is a pale blue one.
        assert_eq!(facade_wall((224, 197, 202), true), Paint);
        assert_eq!(facade_wall((205, 231, 237), true), Paint);
        // A dark grey on a brick house says nothing, and nor does a grey with a red tint:
        // Teglværksgade's brick again. A light grey with no red in it is render, as the pale
        // houses of a street in Slagelse read in the shade; so is a pale blue up to a
        // third of saturation, white garages under the sky.
        assert_eq!(facade_wall((116, 114, 118), true), Unreadable);
        assert_eq!(facade_wall((193, 172, 174), true), Unreadable);
        for pale in [
            (185, 183, 179),
            (196, 202, 188),
            (199, 181, 189),
            (142, 146, 160),
        ] {
            assert_eq!(facade_wall(pale, true), Paint, "{pale:?}");
        }
        assert_eq!(facade_wall((169, 214, 222), true), Paint);
        assert_eq!(facade_wall((230, 218, 211), true), Paint);
        // A dark grey reading of a brick house is its wall in the shade; elsewhere it is render.
        assert_eq!(facade_wall((104, 111, 112), true), Unreadable);
        assert_eq!(facade_wall((104, 111, 112), false), Paint);
        // Plain paint and render stay, on a brick house too.
        for painted in [
            (255, 255, 255),
            (242, 247, 244),
            (208, 202, 189),
            (228, 173, 82),
        ] {
            assert_eq!(facade_wall(painted, true), Paint, "{painted:?}");
        }
        // Sky in glass, a tree in front, a wall in deep shadow.
        for odd in [(68, 102, 137), (108, 150, 90), (90, 74, 110), (33, 27, 64)] {
            assert_eq!(facade_wall(odd, true), Unreadable, "{odd:?}");
            assert_eq!(facade_wall(odd, false), Unreadable, "{odd:?}");
        }
    }

    #[test]
    fn a_measured_roof_colour_must_be_one_a_roof_can_have() {
        // Orange and dark red tile, grey slate and blue-grey zinc are roofs.
        for roof in [
            (189, 97, 28),
            (110, 49, 44),
            (139, 130, 130),
            (114, 129, 143),
            (43, 37, 44),
        ] {
            assert!(roof_colour_reads(roof), "{roof:?}");
        }
        // A tree over the roof, a violet shadow, and roofs in deep shade in Slagelse's centre.
        for odd in [
            (106, 134, 100),
            (91, 115, 72),
            (87, 42, 77),
            (135, 78, 115),
            (24, 39, 56),
            (57, 30, 13),
        ] {
            assert!(!roof_colour_reads(odd), "{odd:?}");
        }
        // Clay tile is warm, or black without a tint; grey, blue and tinted dark readings
        // of it are shade.
        for tile in [
            (189, 97, 28),
            (164, 105, 61),
            (98, 49, 22),
            (182, 169, 121),
            (43, 37, 44),
        ] {
            assert!(clay_tile_tone(tile), "{tile:?}");
        }
        for shade in [
            (81, 98, 102),
            (114, 129, 143),
            (139, 130, 130),
            (101, 108, 106),
            (42, 27, 20),
            (39, 53, 62),
        ] {
            assert!(!clay_tile_tone(shade), "{shade:?}");
        }
    }

    #[test]
    fn small_register_houses_keep_a_calm_front_and_sights_do_not() {
        let tags = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let house = tags(&[("building", "detached"), ("arnis:bbr_id", "b")]);
        assert!(calm_front(&house, 120, 1.0));
        assert!(calm_front(&house, 200, 1.0));
        assert!(
            !calm_front(&house, 201, 1.0),
            "a long front carries its dressing"
        );
        // Half scale: the same house covers a quarter of the blocks.
        assert!(calm_front(&house, 50, 0.5) && !calm_front(&house, 51, 0.5));
        // OSM alone, a sight, a church and a building part are left to upstream.
        assert!(!calm_front(&tags(&[("building", "house")]), 120, 1.0));
        for extra in [
            ("historic", "yes"),
            ("heritage", "2"),
            ("tourism", "museum"),
        ] {
            let sight = tags(&[("building", "yes"), ("arnis:geodanmark_id", "g"), extra]);
            assert!(!calm_front(&sight, 120, 1.0), "{extra:?}");
        }
        let church = tags(&[("building", "church"), ("arnis:bbr_id", "b")]);
        assert!(!calm_front(&church, 120, 1.0));
        let part = tags(&[("building:part", "yes"), ("arnis:bbr_id", "b")]);
        assert!(!calm_front(&part, 120, 1.0));
    }

    #[test]
    fn a_courtyard_block_splits_and_its_courtyard_stays_open() {
        let houses = vec![
            rect(2, 0, 0, 30, 10),
            rect(3, 0, 20, 30, 10),
            rect(4, 0, 10, 10, 10),
            rect(5, 20, 10, 10, 10),
            building(6, 12, 12, 5),
        ];
        let mut elements = vec![courtyard_block(1)];
        assert_eq!(merge(&mut elements, houses, true), (5, 0, 0));
        assert_eq!(ids(&elements), [2, 3, 4, 5, 6]);
        assert_eq!(elements[0].tags()["building:colour"], "yellow");
    }

    #[test]
    fn a_partly_covered_building_or_a_landmark_keeps_its_osm_outline() {
        // Two small houses cover a sixth of the building: it is not a block of them.
        let mut elements = vec![rect(1, 0, 0, 30, 10)];
        assert_eq!(
            merge(
                &mut elements,
                vec![building(2, 0, 0, 5), building(3, 10, 0, 5)],
                true
            ),
            (0, 0, 2)
        );
        assert_eq!(ids(&elements), [1]);
        let mut church = vec![tag(rect(1, 0, 0, 20, 10), "building", "church")];
        merge(
            &mut church,
            vec![building(2, 0, 0, 10), building(3, 10, 0, 10)],
            true,
        );
        assert_eq!(ids(&church), [1]);
        // Overture footprints never split an OSM building.
        let mut overture = vec![rect(1, 0, 0, 20, 10)];
        assert_eq!(
            merge(
                &mut overture,
                vec![building(2, 0, 0, 10), building(3, 10, 0, 10)],
                false
            ),
            (0, 0, 2)
        );
    }

    #[test]
    fn a_house_reaching_into_another_osm_building_does_not_count_for_the_block() {
        // House 3 lies half in the block and half in its neighbour: only house 2 is the
        // block's, and one house is not enough.
        let mut elements = vec![rect(1, 0, 0, 20, 10), rect(9, 20, 0, 10, 10)];
        merge(
            &mut elements,
            vec![building(2, 0, 0, 10), building(3, 15, 0, 10)],
            true,
        );
        assert_eq!(ids(&elements), [1, 9]);
    }

    #[test]
    fn stacked_register_houses_or_a_house_with_its_annex_leave_the_osm_building_alone() {
        let mut elements = vec![rect(1, 0, 0, 20, 10)];
        let houses = vec![
            building(2, 0, 0, 10),
            building(3, 0, 0, 10),
            building(4, 10, 0, 10),
        ];
        assert_eq!(merge(&mut elements, houses, true), (0, 0, 3));
        assert_eq!(ids(&elements), [1]);
        let mut elements = vec![rect(1, 0, 0, 40, 10)];
        let houses = vec![
            rect(2, 0, 0, 32, 10),
            rect(3, 32, 0, 4, 10),
            rect(4, 36, 0, 4, 10),
        ];
        merge(&mut elements, houses, true);
        assert_eq!(ids(&elements), [1]);
    }

    #[test]
    fn a_villa_drawn_with_its_garage_and_shed_is_not_a_block() {
        let mut elements = vec![rect(1, 0, 0, 20, 10)];
        let houses = vec![
            tag(building(2, 0, 0, 10), "building", "detached"),
            tag(rect(3, 10, 0, 5, 10), "building", "garage"),
            tag(rect(4, 15, 0, 5, 10), "building", "shed"),
        ];
        merge(&mut elements, houses, true);
        assert_eq!(ids(&elements), [1]);
        // Nor are two houses and a lean-to under the smallest house size.
        let mut elements = vec![rect(1, 0, 0, 25, 10)];
        let houses = vec![
            building(2, 0, 0, 10),
            building(3, 10, 0, 10),
            rect(4, 20, 0, 4, 5),
        ];
        merge(&mut elements, houses, true);
        assert_eq!(ids(&elements), [1]);
    }

    #[test]
    fn courtyards_stay_empty_unless_a_separate_building_exists() {
        let ProcessedElement::Way(outer) = building(1, 0, 0, 30) else {
            unreachable!()
        };
        let ProcessedElement::Way(inner) = building(2, 5, 5, 20) else {
            unreachable!()
        };
        let relation = ProcessedElement::Relation(ProcessedRelation {
            id: 3,
            tags: outer.tags.clone(),
            members: vec![
                ProcessedMember {
                    role: ProcessedMemberRole::Outer,
                    way: Arc::new(outer),
                },
                ProcessedMember {
                    role: ProcessedMemberRole::Inner,
                    way: Arc::new(inner),
                },
            ],
        });
        let mut elements = vec![relation];
        assert_eq!(
            merge(
                &mut elements,
                vec![building(4, 10, 10, 5), building(5, 0, 0, 4)],
                false
            ),
            (1, 0, 1)
        );
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn python_prepared_registers_reach_the_arnis_parser() {
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("danish_data/fixtures/synthetic.json");
        let args = Args::parse_from([
            "arnis",
            "--bbox",
            "55,11,56,12",
            "--danish-buildings",
            source.to_str().unwrap(),
        ]);
        let mut elements = Vec::new();
        apply(&mut elements, &args, args.bbox.unwrap()).unwrap();
        assert_eq!(elements.len(), 1);
        let tags = elements[0].tags();
        assert_eq!(tags["building:levels"], "2");
        assert_eq!(tags["roof:material"], "roof_tiles");
        assert_eq!(tags["addr:housenumber"], "12A");
        assert_eq!(tags["arnis:bbr_id"], "bbr-1");
        assert!(!tags.contains_key("height"));
        assert!(apply(
            &mut Vec::new(),
            &args,
            LLBBox::new(55.0, 10.0, 56.0, 12.0).unwrap()
        )
        .is_err());
    }

    #[test]
    fn real_hedges_and_scrub_join_alongside_the_buildings() {
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("danish_data/fixtures/synthetic.json");
        let mut supplement: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(source).unwrap()).unwrap();
        let elements = supplement["elements"].as_array_mut().unwrap();
        let mut node = |id: u64, lat: f64, lon: f64| {
            elements.push(serde_json::json!({"type": "node", "id": id, "lat": lat, "lon": lon}));
            id
        };
        let a = node(9001, 55.4731, 11.3729);
        let b = node(9002, 55.4731, 11.3731);
        let hedge = serde_json::json!({"type": "way", "id": 9100, "nodes": [a, b],
            "tags": {"barrier": "hedge", "arnis:hedge": "geodanmark"}});
        elements.push(hedge);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("supplement.json");
        std::fs::write(&path, supplement.to_string()).unwrap();
        let args = Args::parse_from([
            "arnis",
            "--bbox",
            "55,11,56,12",
            "--danish-buildings",
            path.to_str().unwrap(),
        ]);
        let mut elements = Vec::new();
        apply(&mut elements, &args, args.bbox.unwrap()).unwrap();
        assert_eq!(elements.len(), 2, "the building and the hedge");
        assert!(elements
            .iter()
            .any(|e| e.tags().get("barrier").is_some_and(|v| v == "hedge")));
    }

    #[test]
    fn slagelse_defaults_to_real_terrain_from_mapterhorn() {
        use crate::elevation::selector::{select_provider, SourceMode};
        let args = Args::parse_from(["arnis", "--bbox", "55.398,11.349,55.410,11.369"]);
        assert!(matches!(args.mode, crate::args::GenerationMode::GeoTerrain));
        assert!(!args.aws_only_elevation);
        assert_eq!(
            select_provider(&args.bbox.unwrap(), SourceMode::Auto).name(),
            "mapterhorn"
        );
    }
}
