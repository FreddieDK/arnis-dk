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
    "shed", "garage", "garages", "carport", "greenhouse", "roof", "hut", "outbuilding",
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
            .map(|&(i, iou)| (i, iou * (area + index.shapes[&i].unsigned_area()) / (1.0 + iou)))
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
/// fibre cement and thatch. Felt is left out, as it covers flat roofs too.
const PITCHED_ROOF_MATERIALS: [&str; 4] = ["roof_tiles", "concrete", "fibercement", "thatch"];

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
const TOWER_INHERITS: [&str; 6] = [
    "building:material",
    "building:colour",
    "building:facade:material",
    "roof:material",
    "roof:colour",
    "start_date",
];

/// The element whose measured wall and roof colours `element_id` wears: a church tower wears
/// its church's, any other building its own.
pub fn colour_owner(element_id: u64, tags: &HashMap<String, String>) -> u64 {
    tags.get(TOWER_TAG)
        .and_then(|host| host.parse().ok())
        .unwrap_or(element_id)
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
            (ring[i].0 + a * n1.0 + b * n2.0, ring[i].1 + a * n1.1 + b * n2.1)
        })
        .collect()
}

/// The nodes of `outline` on the block grid, closed: a node of `old` where one stood on the
/// corner, so an entrance mapped on the outline stays, and a new one elsewhere.
fn outline_nodes(outline: &LineString<f64>, old: &[ProcessedNode], seed: u64) -> Option<Vec<ProcessedNode>> {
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
            old.iter().find(|n| n.x == x && n.z == z).cloned().unwrap_or_else(|| ProcessedNode {
                id: (1 << 59)
                    | (seed
                        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                        .wrapping_add(i as u64)
                        .wrapping_mul(0xBF58_476D_1CE4_E5B9)
                        & ((1 << 59) - 1)),
                tags: HashMap::new(),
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
    let mut pieces: Vec<Polygon<f64>> = shape.0.into_iter().filter(|p| p.unsigned_area() >= sliver).collect();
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
fn attach_towers(elements: &mut Vec<ProcessedElement>, towers: Vec<ProcessedElement>, scale: f64) -> usize {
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
                (n.x as f64 - bounds.center().x).abs() < 200.0 && (n.z as f64 - bounds.center().y).abs() < 200.0
            }) {
                continue;
            }
            let Some(shape) = footprint(element) else {
                continue;
            };
            let inside = shape.intersection(&MultiPolygon(vec![surveyed.clone()])).unsigned_area();
            if inside >= TOWER_INSIDE * area && host.is_none_or(|(_, best)| inside > best) {
                host = Some((i, inside));
            }
        }
        let Some((at, _)) = host else {
            // A tower with no church under it stands as it was surveyed.
            placed.push((elements.len().saturating_sub(1), ProcessedElement::Way(tower)));
            continue;
        };
        let church = elements[at].tags();
        tower.tags.insert(TOWER_TAG.into(), elements[at].id().to_string());
        for key in ["building", "amenity", "historic", "heritage"] {
            if let Some(value) = church.get(key) {
                tower.tags.insert(format!("{}{key}", osm_parser::OUTLINE_PREFIX), value.clone());
            }
        }
        for key in TOWER_INHERITS {
            if let (Some(value), false) = (church.get(key), tower.tags.contains_key(key)) {
                tower.tags.insert(key.into(), value.clone());
            }
        }
        if let ProcessedElement::Way(way) = &mut elements[at] {
            let whole = Polygon::new(ring(way), vec![]);
            let mut corners: Vec<(f64, f64)> = surveyed.exterior().coords().map(|c| (c.x, c.y)).collect();
            corners.pop();
            // Where the church ends at a side of the tower, its outline within reach of that
            // side is the tower's own wall, so no strip of church is left standing round the
            // tower. Where the church goes on, the side stays where it was surveyed.
            let normals = outward(&corners);
            let slack: Vec<f64> = (0..corners.len())
                .map(|i| {
                    let (a, b) = (corners[i], corners[(i + 1) % corners.len()]);
                    let out = (normals[i].0 * TOWER_PROBE_M * scale, normals[i].1 * TOWER_PROBE_M * scale);
                    let beyond = Polygon::new(
                        LineString::from(vec![a, b, (b.0 + out.0, b.1 + out.1), (a.0 + out.0, a.1 + out.1)]),
                        vec![],
                    );
                    let joined = whole.intersection(&beyond).unsigned_area() >= TOWER_JOINED * beyond.unsigned_area();
                    if joined { 0.0 } else { TOWER_SLACK_M * scale }
                })
                .collect();
            let reach = Polygon::new(LineString::from(grown(&corners, &slack)), vec![]);
            let ground = one_piece(whole.intersection(&reach).union(&MultiPolygon(vec![surveyed.clone()])), 0.1 * area);
            let rest = ground.as_ref().and_then(|ground| one_piece(whole.difference(ground), 0.25 * area));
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
    let (r, g, b) = (f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0);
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
///   the photo plainly shows paint: any warm tone is red brick, a muted yellow is yellow
///   brick, and only white, light grey or a strong yellow is paint or render.
/// - Green, blue, violet and near black are glass, trees or shadow, never a wall; so is
///   a mid or dark grey on a brick building, which is its wall in the shade.
pub fn facade_wall(rgb: (u8, u8, u8), brick_built: bool) -> FacadeWall {
    let (hue, saturation, value) = hsv(rgb);
    if value < 0.30
        || (saturation >= 0.12 && (80.0..330.0).contains(&hue))
        || (brick_built && saturation < 0.12 && value < 0.62)
    {
        return FacadeWall::Unreadable;
    }
    if saturation >= 0.35 && !(32.0..350.0).contains(&hue) {
        return FacadeWall::RedBrick;
    }
    if brick_built && saturation >= 0.12 {
        if !(32.0..340.0).contains(&hue) {
            return FacadeWall::RedBrick;
        }
        if saturation < 0.45 {
            return FacadeWall::YellowBrick;
        }
    }
    FacadeWall::Paint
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
            tags.entry(key.to_string()).or_insert_with(|| value.clone());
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
                        if !tags.contains_key(key) {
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
    let (added, filled, skipped) = merge(elements, incoming, true);
    println!("Danish buildings: {added} added, {filled} enriched, {skipped} overlapping footprints omitted");
    if !greenery.is_empty() {
        println!("Danish hedges and scrub: {}", greenery.len());
        elements.extend(greenery);
    }
    if !towers.is_empty() {
        let count = towers.len();
        let stepped_aside = attach_towers(elements, towers, args.scale);
        println!("Danish church towers: {count}, {stepped_aside} with the church's outline stepping aside");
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
                tags: HashMap::new(),
            })
            .collect(),
        })
    }

    /// A church of one outline: a nave of 30 by 12 with a tower of 10 by 10 at its west end.
    fn church(id: u64) -> ProcessedElement {
        let corners = [(10, 0), (40, 0), (40, 12), (10, 12), (10, 11), (0, 11), (0, 1), (10, 1), (10, 0)];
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
                    tags: HashMap::new(),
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
        (xs.clone().min().unwrap(), zs.clone().min().unwrap(), xs.max().unwrap(), zs.max().unwrap())
    }

    #[test]
    fn a_church_steps_aside_for_its_tower() {
        // The tower was surveyed a block inside the outline the church is mapped with.
        let mut elements = vec![building(5, 100, 100, 10), church(1), building(6, 200, 200, 10)];
        assert_eq!(attach_towers(&mut elements, vec![tower(9, 1, 2, 8)], 1.0), 1);
        assert_eq!(elements.iter().map(|e| e.id()).collect::<Vec<_>>(), [5, 1, 9, 6], "drawn right after its church");
        // The tower takes the ground the outline draws for it, and stops where the nave begins.
        assert_eq!(bounds(&elements[2]), (0, 1, 9, 11));
        assert_eq!(bounds(&elements[1]), (9, 0, 40, 12));
        let (ProcessedElement::Way(nave), ProcessedElement::Way(part)) = (&elements[1], &elements[2]) else {
            panic!("ways")
        };
        assert_eq!(nave.nodes.first().map(|n| (n.x, n.z)), nave.nodes.last().map(|n| (n.x, n.z)));
        assert!(nave.nodes.iter().any(|n| n.id == 101 && (n.x, n.z) == (40, 0)), "old corners keep their nodes");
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
        assert_eq!(attach_towers(&mut elements, vec![tower(9, 20, 3, 6)], 1.0), 0);
        assert_eq!(bounds(&elements[0]), before);
        assert_eq!(bounds(&elements[1]), (20, 3, 26, 9));
        assert_eq!(elements[1].tags()[TOWER_TAG], "1");
        // And one with no building under it stands as it was surveyed.
        let mut elements = vec![building(5, 100, 100, 10)];
        assert_eq!(attach_towers(&mut elements, vec![tower(9, 0, 0, 8)], 1.0), 0);
        assert_eq!(elements[1].tags()[TOWER_TAG], "a-geodanmark-id");
        assert_eq!(colour_owner(9, elements[1].tags()), 9);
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
        merge(&mut elements, vec![one, two], true);
        assert!(!elements[0].tags().contains_key("arnis:address"));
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
        assert_eq!(by_id(4)["building"], "house", "the register's own type wins");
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
    fn a_measured_facade_colour_keeps_brick_where_the_wall_is_brick() {
        use FacadeWall::*;
        // Slagelse's churches as the photos measured them: brick, with no material tag.
        for church in [(214, 144, 90), (171, 125, 94), (196, 119, 64), (228, 162, 124), (242, 164, 96)] {
            assert_eq!(facade_wall(church, false), RedBrick, "{church:?}");
        }
        // Sunlit brick reads pale: brick only where the building is known to be brick.
        assert_eq!(facade_wall((233, 204, 178), true), RedBrick);
        assert_eq!(facade_wall((233, 204, 178), false), Paint);
        for yellow in [(220, 212, 190), (192, 166, 130), (229, 193, 136)] {
            assert_eq!(facade_wall(yellow, true), YellowBrick, "{yellow:?}");
            assert_eq!(facade_wall(yellow, false), Paint, "{yellow:?}");
        }
        // A grey reading of a brick house is its wall in the shade; elsewhere it is render.
        assert_eq!(facade_wall((124, 131, 132), true), Unreadable);
        assert_eq!(facade_wall((124, 131, 132), false), Paint);
        // Plain paint and render stay, on a brick house too.
        for painted in [(255, 255, 255), (242, 247, 244), (208, 202, 189), (228, 173, 82)] {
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
        for roof in [(189, 97, 28), (110, 49, 44), (139, 130, 130), (114, 129, 143), (43, 37, 44)] {
            assert!(roof_colour_reads(roof), "{roof:?}");
        }
        // A tree over the roof, a violet shadow, and roofs in deep shade in Slagelse's centre.
        for odd in [(106, 134, 100), (91, 115, 72), (87, 42, 77), (135, 78, 115), (24, 39, 56), (57, 30, 13)] {
            assert!(!roof_colour_reads(odd), "{odd:?}");
        }
        // Clay tile is warm, or black without a tint; grey, blue and tinted dark readings
        // of it are shade.
        for tile in [(189, 97, 28), (164, 105, 61), (98, 49, 22), (182, 169, 121), (43, 37, 44)] {
            assert!(clay_tile_tone(tile), "{tile:?}");
        }
        for shade in [(81, 98, 102), (114, 129, 143), (139, 130, 130), (101, 108, 106), (42, 27, 20), (39, 53, 62)] {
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
        assert!(!calm_front(&house, 201, 1.0), "a long front carries its dressing");
        // Half scale: the same house covers a quarter of the blocks.
        assert!(calm_front(&house, 50, 0.5) && !calm_front(&house, 51, 0.5));
        // OSM alone, a sight, a church and a building part are left to upstream.
        assert!(!calm_front(&tags(&[("building", "house")]), 120, 1.0));
        for extra in [("historic", "yes"), ("heritage", "2"), ("tourism", "museum")] {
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
            merge(&mut elements, vec![building(2, 0, 0, 5), building(3, 10, 0, 5)], true),
            (0, 0, 2)
        );
        assert_eq!(ids(&elements), [1]);
        let mut church = vec![tag(rect(1, 0, 0, 20, 10), "building", "church")];
        merge(&mut church, vec![building(2, 0, 0, 10), building(3, 10, 0, 10)], true);
        assert_eq!(ids(&church), [1]);
        // Overture footprints never split an OSM building.
        let mut overture = vec![rect(1, 0, 0, 20, 10)];
        assert_eq!(
            merge(&mut overture, vec![building(2, 0, 0, 10), building(3, 10, 0, 10)], false),
            (0, 0, 2)
        );
    }

    #[test]
    fn a_house_reaching_into_another_osm_building_does_not_count_for_the_block() {
        // House 3 lies half in the block and half in its neighbour: only house 2 is the
        // block's, and one house is not enough.
        let mut elements = vec![rect(1, 0, 0, 20, 10), rect(9, 20, 0, 10, 10)];
        merge(&mut elements, vec![building(2, 0, 0, 10), building(3, 15, 0, 10)], true);
        assert_eq!(ids(&elements), [1, 9]);
    }

    #[test]
    fn stacked_register_houses_or_a_house_with_its_annex_leave_the_osm_building_alone() {
        let mut elements = vec![rect(1, 0, 0, 20, 10)];
        let houses = vec![building(2, 0, 0, 10), building(3, 0, 0, 10), building(4, 10, 0, 10)];
        assert_eq!(merge(&mut elements, houses, true), (0, 0, 3));
        assert_eq!(ids(&elements), [1]);
        let mut elements = vec![rect(1, 0, 0, 40, 10)];
        let houses = vec![rect(2, 0, 0, 32, 10), rect(3, 32, 0, 4, 10), rect(4, 36, 0, 4, 10)];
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
        let houses = vec![building(2, 0, 0, 10), building(3, 10, 0, 10), rect(4, 20, 0, 4, 5)];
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
