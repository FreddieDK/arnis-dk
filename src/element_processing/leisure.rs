use crate::args::Args;
use crate::block_definitions::*;
use crate::bresenham::bresenham_line;
use crate::deterministic_rng::element_rng;
use crate::element_processing::bridges::BridgeSurfaceMap;
use crate::element_processing::raceways;
use crate::element_processing::surfaces::get_blocks_for_surface;
use crate::element_processing::tree::Tree;
use crate::floodfill_cache::{
    edge_in_hole, in_hole, is_oversized_ring, without_holes, BuildingFootprintBitmap,
    CoordinateBitmap, FloodFillCache, Holes, InnerRings,
};
use crate::osm_parser::{ProcessedElement, ProcessedMemberRole, ProcessedRelation, ProcessedWay};
use crate::world_editor::WorldEditor;
use rand::RngExt;
use std::collections::{HashMap, HashSet};

/// A surface park can have a positive layer over e.g. a car park. Only
/// explicit floors and structures give a reason to lift it off the ground.
pub(crate) fn ground_playground(tags: &HashMap<String, String>) -> bool {
    let get = |key: &str| tags.get(key).map(String::as_str);
    get("indoor") != Some("yes")
        && !matches!(get("location"), Some("underground" | "roof" | "rooftop"))
        && matches!(get("bridge"), None | Some("no"))
        && matches!(get("level"), None | Some("0"))
        && !get("layer").is_some_and(|s| s.starts_with('-'))
}

#[allow(clippy::too_many_arguments)]
pub fn generate_leisure(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    args: &Args,
    flood_fill_cache: &FloodFillCache,
    building_footprints: &BuildingFootprintBitmap,
    bridge_surface: &BridgeSurfaceMap,
    road_mask: &CoordinateBitmap,
    coastlines: &[ProcessedWay],
) {
    leisure_area(
        editor,
        element,
        args,
        flood_fill_cache,
        building_footprints,
        bridge_surface,
        road_mask,
        None,
        coastlines,
    );
}

/// A leisure area less the cells of `holes`.
#[allow(clippy::too_many_arguments)]
fn leisure_area(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    args: &Args,
    flood_fill_cache: &FloodFillCache,
    building_footprints: &BuildingFootprintBitmap,
    bridge_surface: &BridgeSurfaceMap,
    road_mask: &CoordinateBitmap,
    holes: Option<&Holes>,
    coastlines: &[ProcessedWay],
) {
    if let Some(leisure_type) = element.tags.get("leisure") {
        // A reserve is a boundary around whatever grows there, which the land cover draws.
        if leisure_type == "nature_reserve"
            || (leisure_type == "playground" && !ground_playground(&element.tags))
        {
            return;
        }
        let mut previous_node: Option<(i32, i32)> = None;
        let mut corner_count: i32 = 0;
        let mut current_leisure: Vec<(i32, i32)> = vec![];

        // Determine block type based on leisure type
        let mut block_type: Block = match leisure_type.as_str() {
            "park" | "garden" | "disc_golf_course" | "golf_course" => GRASS_BLOCK,
            "schoolyard" => BLACK_CONCRETE,
            "playground" | "dog_park" => {
                let dry = element.nodes.first().is_some_and(|n| {
                    let here = editor.local_climate(n.x, n.z);
                    here.unwrap_or_else(|| editor.climate()).is_dry()
                });
                if dry {
                    SAND
                } else {
                    GRASS_BLOCK
                }
            }
            // Watered even in dry country.
            "recreation_ground" => GRASS_BLOCK,
            "pitch" => GREEN_STAINED_HARDENED_CLAY,
            "beach_resort" => SAND,
            // Area in a larger body of water. Pools have their own basin in swimming_pools.rs.
            "swimming_area" => WATER,
            "marina" => WATER, // A sort of parking lot for small watercraft
            "bathing_place" => SMOOTH_SANDSTONE, // Could be sand or concrete
            "outdoor_seating" => SMOOTH_STONE, //Usually stone or stone bricks
            "water_park" | "slipway" => LIGHT_GRAY_CONCRETE, // Water park area, not the pool. Usually is concrete
            "track" => raceways::track_area_block(&element.tags).unwrap_or(GRASS_BLOCK),
            _ => GRASS_BLOCK,
        };
        if matches!(leisure_type.as_str(), "pitch" | "track") {
            if let Some(block) =
                crate::element_processing::sport_pitches::default_surface(&element.tags)
            {
                block_type = block;
            }
        }
        // Explicit surface=* overrides the category default. Leave
        // `block_type` untouched for unknown surface values so existing
        // behaviour is preserved.
        let mapped_surface = element.tags.get("surface").and_then(|surface| {
            if leisure_type == "playground" && surface == "rubber" {
                Some(RED_TERRACOTTA)
            } else {
                get_blocks_for_surface(surface).map(|blocks| blocks[0])
            }
        });
        if let Some(surface) = mapped_surface {
            block_type = surface;
        }

        if crate::element_processing::sport_pitches::is_running_loop(element, args.scale) {
            running_loop(editor, element, block_type, args.scale);
            return;
        }

        // Resolve the fill before painting the edge, for the same reason as in natural.rs:
        // a closed ring the fill refused must not leave a border around unfilled ground.
        // Hole cells are skipped where read, so the shared fill is not copied.
        let filled_area = flood_fill_cache.get_or_compute(element, args.timeout.as_ref());
        if filled_area.is_empty() && is_oversized_ring(element) {
            return;
        }
        if leisure_type == "ice_rink" {
            super::ice_rinks::generate_ice_rink(editor, element, &filled_area, holes);
            return;
        }
        // Arnis-DK: a marina's water goes only where the coastline puts the sea
        // (`marina_water`), not over the land the marina is mapped round.
        let wet =
            (leisure_type == "marina").then(|| marina_water(filled_area.as_slice(), coastlines));
        let dry = |x: i32, z: i32| wet.as_ref().is_some_and(|w| !w.contains(&(x, z)));

        // Smaller areas come first, so a pitch's grass is down before the ground round it.
        let turf = leisure_type == "pitch" && block_type == GRASS_BLOCK;
        let repaves = block_type != GRASS_BLOCK;

        // Process leisure area nodes
        for node in &element.nodes {
            if let Some(prev) = previous_node {
                // Draw a line between the current and previous node
                let bresenham_points: Vec<(i32, i32, i32)> =
                    bresenham_line(prev.0, 0, prev.1, node.x, 0, node.z);
                for (bx, _, bz) in bresenham_points {
                    if edge_in_hole(holes, bx, bz)
                        || dry(bx, bz)
                        || repaves && editor.is_turf(bx, bz)
                    {
                        continue;
                    }
                    // On a mapped road or path the edge goes only over grass, so a path it runs
                    // along stays whole; on a plaza or schoolyard a pitch still shows.
                    let over: &[Block] = if road_mask.contains(bx, bz) {
                        &[GRASS_BLOCK]
                    } else {
                        &[
                            GRASS_BLOCK,
                            STONE_BRICKS,
                            SMOOTH_STONE,
                            LIGHT_GRAY_CONCRETE,
                            COBBLESTONE,
                            COBBLED_DEEPSLATE,
                            GRAY_CONCRETE,
                        ]
                    };
                    editor.set_block(block_type, bx, 0, bz, Some(over), None);
                }

                current_leisure.push((node.x, node.z));
                corner_count += 1;
            }
            previous_node = Some((node.x, node.z));
        }

        // A paved ground the sealing mask leaves open, such as a stadium's concourse,
        // would otherwise repave the grass of the pitches inside it.
        let spares_nested_turf = block_type != GRASS_BLOCK
            && !crate::floodfill_cache::SEALED_LEISURE.contains(&leisure_type.as_str());

        // Flood-fill the interior of the leisure area using cache
        if corner_count > 0 {
            // Use deterministic RNG seeded by element ID for consistent results across region boundaries
            let mut rng = element_rng(element.id);

            for &(x, z) in filled_area.iter() {
                if in_hole(holes, x, z) || dry(x, z) {
                    continue;
                }
                if leisure_type == "schoolyard" && editor.nested_area_owns(x, z) {
                    continue;
                }
                if spares_nested_turf && editor.surface_is_sealed(x, z) {
                    continue;
                }
                if repaves && editor.is_turf(x, z) {
                    continue;
                }
                if turf {
                    editor.register_turf(x, z);
                }
                editor.set_block(block_type, x, 0, z, Some(&[GRASS_BLOCK]), None);
                let park = matches!(leisure_type.as_str(), "park" | "garden");
                let (in_bounds, owned) =
                    (park && editor.in_bounds(x, z), park && editor.owns(x, z));
                // Grass on the column and no paving over it, read once for the lawn and
                // the plants below.
                let open_grass = (in_bounds || owned)
                    && editor.check_for_block(x, 0, z, Some(&[GRASS_BLOCK]))
                    && !editor.surface_is_sealed(x, z);
                // Only cells in this editor, halo included so the tiles agree where a
                // patch reaches across. Woods and scrub the land cover sees in a park
                // keep their floor.
                let lawn = in_bounds
                    && open_grass
                    && crate::land_cover::mown_cover(editor.land_cover_class(x, z));
                if lawn {
                    editor.mark_ground(crate::world_editor::GroundMark::Lawn, x, z);
                }

                // Land-cover water is skipped because a park often spans its
                // own lake, and the carve after this leaves plants floating. A pitch
                // or path inside the park is drawn after it, so its columns still
                // read as grass here and only the mask tells them apart. Halo cells
                // are left to the tile that owns them, whose own random sequence
                // decides what grows there.
                let plants = owned && open_grass && !editor.is_lc_water(x, z);
                if plants {
                    let random_choice: i32 = rng.random_range(0..1000);

                    // A mown lawn takes the odd flower and tuft, the park's woods and
                    // scrub their flowers, ferns and grass; bushes and trees in both.
                    match random_choice {
                        0..30 if !lawn => {
                            if random_choice < 22 {
                                crate::ground_decoration::place_scattered_flower(
                                    editor,
                                    x,
                                    z,
                                    crate::ground_decoration::FlowerSetting::Garden,
                                );
                            } else {
                                editor.set_block(FERN, x, 1, z, None, None);
                            }
                        }
                        0..15 => {
                            crate::ground_decoration::place_scattered_flower(
                                editor,
                                x,
                                z,
                                crate::ground_decoration::FlowerSetting::Garden,
                            );
                        }
                        30..90 if !lawn => {
                            editor.set_block(GRASS, x, 1, z, None, None);
                        }
                        30..45 => {
                            editor.set_block(GRASS, x, 1, z, None, None);
                        }
                        90..105 => {
                            crate::element_processing::bush::place_bush(
                                editor,
                                x,
                                z,
                                crate::element_processing::bush::BushKind::Garden,
                            );
                        }
                        105..120 => {
                            // Only where land cover says woody, else a park
                            // canopies its own meadows.
                            if editor.land_cover_backs_trees(x, z) {
                                Tree::create(
                                    editor,
                                    (x, 1, z),
                                    Some(building_footprints),
                                    Some(bridge_surface),
                                );
                            } else {
                                editor.set_block(GRASS, x, 1, z, None, None);
                            }
                        }
                        _ => {}
                    }
                }
            }

            if leisure_type == "playground"
                && !args.mode.natural_land_cover()
                && element
                    .tags
                    .get("playground")
                    .is_none_or(|v| v != "splash_pad")
            {
                let filled_area = without_holes(&filled_area, holes);
                crate::structures::playground::scatter_playgrounds(
                    editor,
                    filled_area.as_slice(),
                    road_mask,
                    building_footprints,
                    bridge_surface,
                    element.id,
                    mapped_surface.unwrap_or(SAND),
                );
            }

            if leisure_type == "pitch" {
                let filled_area = without_holes(&filled_area, holes);
                // Clear park/ground vegetation scattered onto the pitch before marking,
                // but not the hedge around it.
                for &(x, z) in filled_area.iter() {
                    if editor.is_hedge(x, z) {
                        continue;
                    }
                    editor.set_block(
                        AIR,
                        x,
                        1,
                        z,
                        Some(crate::ground_decoration::LOOSE_PLANTS),
                        None,
                    );
                }
                crate::element_processing::sport_pitches::draw_pitch_markings(
                    editor,
                    element,
                    filled_area.as_slice(),
                    block_type,
                );
            }
        }
    }
}

/// Arnis-DK: the coastline's ways (`osm_parser::COASTLINE_TAG`), for marinas.
pub fn coastlines(elements: &[ProcessedElement]) -> Vec<ProcessedWay> {
    elements
        .iter()
        .filter_map(|element| match element {
            ProcessedElement::Way(way)
                if way.nodes.len() >= 2
                    && way.tags.contains_key(crate::osm_parser::COASTLINE_TAG) =>
            {
                Some(way.clone())
            }
            _ => None,
        })
        .collect()
}

/// Arnis-DK: the cells of a marina's `area` that lie on the sea side of the coastline.
/// OpenStreetMap maps a marina round its basins and the land beside them, quays, boat
/// storage and lawns, and keeps the land on the left of a coastline's way. Filled with water
/// whole, the marina drowned the museum island and the park before Vikingeskibsmuseet in
/// Roskilde and Rungsted's boatyards; left dry, it lost the basins the land cover reads as
/// built-up for their boats and jetties. Each cell takes the side of the coastline that
/// reaches it first across the marina; the coastline's own cells are the shore, and a part no
/// coastline reaches stays water, as a marina on a lake does.
fn marina_water(area: &[(i32, i32)], coastlines: &[ProcessedWay]) -> HashSet<(i32, i32)> {
    const SEA: u8 = 1;
    const LAND: u8 = 2;
    const SHORE: u8 = 3;
    let Some((min_x, max_x, min_z, max_z)) = area.iter().fold(None, |acc, &(x, z)| {
        let (a, b, c, d) = acc.unwrap_or((x, x, z, z));
        Some((a.min(x), b.max(x), c.min(z), d.max(z)))
    }) else {
        return HashSet::new();
    };
    let (width, height) = ((max_x - min_x + 1) as usize, (max_z - min_z + 1) as usize);
    let cell = |x: i32, z: i32| {
        { (min_x..=max_x).contains(&x) && (min_z..=max_z).contains(&z) }
            .then(|| (z - min_z) as usize * width + (x - min_x) as usize)
    };
    let mut inside = vec![false; width * height];
    for &(x, z) in area {
        if let Some(i) = cell(x, z) {
            inside[i] = true;
        }
    }
    let mut label = vec![0u8; width * height];
    let mut seeds: Vec<(usize, u8)> = Vec::new();
    for way in coastlines {
        for pair in way.nodes.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            if a.x.max(b.x) < min_x - 2
                || a.x.min(b.x) > max_x + 2
                || a.z.max(b.z) < min_z - 2
                || a.z.min(b.z) > max_z + 2
            {
                continue;
            }
            for (x, _, z) in bresenham_line(a.x, 0, a.z, b.x, 0, b.z) {
                if let Some(i) = cell(x, z) {
                    label[i] = SHORE;
                }
            }
            let (dx, dz) = (f64::from(b.x - a.x), f64::from(b.z - a.z));
            let length = dx.hypot(dz);
            if length == 0.0 {
                continue;
            }
            // Left of the way's direction, with z running south.
            let (left_x, left_z) = (dz / length, -dx / length);
            let steps = length.ceil() as i32;
            for k in 0..=steps {
                let t = f64::from(k) / f64::from(steps);
                let (px, pz) = (f64::from(a.x) + dx * t, f64::from(a.z) + dz * t);
                for (side, offset) in [(LAND, 1.5), (SEA, -1.5)] {
                    let x = (px + left_x * offset).round() as i32;
                    let z = (pz + left_z * offset).round() as i32;
                    if let Some(i) = cell(x, z) {
                        seeds.push((i, side));
                    }
                }
            }
        }
    }
    // Seeds after every shore is drawn, so none lands on a later way's line.
    let mut queue = std::collections::VecDeque::new();
    for (i, side) in seeds {
        if inside[i] && label[i] == 0 {
            label[i] = side;
            queue.push_back(i);
        }
    }
    while let Some(i) = queue.pop_front() {
        let (x, z) = (i % width, i / width);
        let mut next = |j: usize| {
            if inside[j] && label[j] == 0 {
                label[j] = label[i];
                queue.push_back(j);
            }
        };
        if x > 0 {
            next(i - 1);
        }
        if x + 1 < width {
            next(i + 1);
        }
        if z > 0 {
            next(i - width);
        }
        if z + 1 < height {
            next(i + width);
        }
    }
    area.iter()
        .copied()
        .filter(|&(x, z)| cell(x, z).is_some_and(|i| matches!(label[i], SEA | 0)))
        .collect()
}

/// Metres across a running track mapped as a line, without a `width`: five or six lanes.
const RUNNING_TRACK_M: f64 = 7.0;

/// The lanes of a running track mapped as the line round its infield, on the grass only.
fn running_loop(editor: &mut WorldEditor, way: &ProcessedWay, block: Block, scale: f64) {
    let metres = way
        .tags
        .get("width")
        .and_then(|w| w.trim_end_matches('m').trim().parse::<f64>().ok())
        .filter(|w| (1.0..=20.0).contains(w))
        .unwrap_or(RUNNING_TRACK_M);
    let half = metres * scale / 2.0;
    let reach = half.ceil() as i32;
    for pair in way.nodes.windows(2) {
        for (x, _, z) in bresenham_line(pair[0].x, 0, pair[0].z, pair[1].x, 0, pair[1].z) {
            for dx in -reach..=reach {
                for dz in -reach..=reach {
                    // A grass pitch keeps its turf where the lanes graze it.
                    if f64::from(dx * dx + dz * dz) <= half * half
                        && !editor.is_turf(x + dx, z + dz)
                    {
                        editor.set_block(block, x + dx, 0, z + dz, Some(&[GRASS_BLOCK]), None);
                    }
                }
            }
        }
    }
}

/// Leisure relations drawn as areas: parks, pitches, running tracks round their infield, and
/// track areas raced by motor sport.
pub fn relation_is_area(tags: &HashMap<String, String>) -> bool {
    match tags.get("leisure").map(String::as_str) {
        Some("park" | "pitch") => true,
        Some("track") => {
            raceways::track_area_block(tags).is_some()
                || crate::element_processing::sport_pitches::is_running_ring(tags)
        }
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn generate_leisure_from_relation(
    editor: &mut WorldEditor,
    rel: &ProcessedRelation,
    args: &Args,
    flood_fill_cache: &FloodFillCache,
    building_footprints: &BuildingFootprintBitmap,
    bridge_surface: &BridgeSurfaceMap,
    road_mask: &CoordinateBitmap,
    coastlines: &[ProcessedWay],
) {
    if relation_is_area(&rel.tags) {
        // Process each outer member way individually using cached flood fill.
        // We intentionally do not combine all outer nodes into one mega-way,
        // because that creates a nonsensical polygon spanning the whole relation
        // extent, misses the flood fill cache, and can cause multi-GB allocations.
        let inners = InnerRings::of(rel);
        for member in &rel.members {
            if member.role == ProcessedMemberRole::Outer {
                let holes = flood_fill_cache.holes_in(&member.way, &inners, args.timeout.as_ref());
                // Use relation tags so the member inherits the relation's leisure=* type
                let way_with_rel_tags = ProcessedWay {
                    id: member.way.id,
                    nodes: member.way.nodes.clone(),
                    tags: rel.tags.clone(),
                };
                leisure_area(
                    editor,
                    &way_with_rel_tags,
                    args,
                    flood_fill_cache,
                    building_footprints,
                    bridge_surface,
                    road_mask,
                    holes.as_ref(),
                    coastlines,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::element_processing::building_test_support::*;
    use crate::osm_parser::{ProcessedElement, ProcessedNode};
    use clap::Parser;

    /// A marina over a lawn, with `coastlines`; the water it lays north and south of z 30.
    fn marina_water_on_a_lawn(coastlines: &[ProcessedWay]) -> (usize, usize) {
        let xzbbox = XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        for x in 0..60 {
            for z in 0..60 {
                editor.set_block(GRASS_BLOCK, x, 0, z, None, None);
            }
        }
        let args = Args::parse_from(["arnis", "--bbox", "1,2,3,4"]);
        let bridges = no_bridges(&editor);
        let way = rect_way(1, 5, 5, 50, 50, &[("leisure", "marina")]);
        generate_leisure(
            &mut editor,
            &way,
            &args,
            &FloodFillCache::new(),
            &BuildingFootprintBitmap::new_empty(),
            &bridges,
            &CoordinateBitmap::new_empty(),
            coastlines,
        );
        (
            count_blocks(&editor, 0..60, 0..30, 0, &[WATER]),
            count_blocks(&editor, 0..60, 31..60, 0, &[WATER]),
        )
    }

    /// A coastline across the marina at z 30, heading west: the land on its left, south.
    fn coast_at_30() -> ProcessedWay {
        let node = |id, x| ProcessedNode {
            id,
            tags: Default::default(),
            x,
            z: 30,
        };
        ProcessedWay {
            id: 9,
            nodes: vec![node(91, 70), node(92, -10)],
            tags: tag_map(&[(crate::osm_parser::COASTLINE_TAG, "yes")]),
        }
    }

    #[test]
    fn a_running_track_relation_is_red_round_a_green_infield() {
        let xzbbox = XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        for x in 0..60 {
            for z in 0..60 {
                editor.set_block(GRASS_BLOCK, x, 0, z, None, None);
            }
        }
        let args = Args::parse_from(["arnis", "--bbox", "1,2,3,4"]);
        let bridges = no_bridges(&editor);
        let member = |role, way| crate::osm_parser::ProcessedMember {
            role,
            way: std::sync::Arc::new(way),
        };
        let relation = |tags: &[(&str, &str)]| ProcessedRelation {
            id: 3,
            tags: tag_map(tags),
            members: vec![
                member(ProcessedMemberRole::Outer, rect_way(1, 5, 5, 54, 54, &[])),
                member(ProcessedMemberRole::Inner, rect_way(2, 15, 15, 44, 44, &[])),
            ],
        };
        let mut red = |tags: &[(&str, &str)]| {
            generate_leisure_from_relation(
                &mut editor,
                &relation(tags),
                &args,
                &FloodFillCache::new(),
                &BuildingFootprintBitmap::new_empty(),
                &bridges,
                &CoordinateBitmap::new_empty(),
                &[],
            );
            (
                count_blocks(&editor, 6..14, 6..53, 0, &[RED_TERRACOTTA]),
                count_blocks(&editor, 17..42, 17..42, 0, &[RED_TERRACOTTA]),
            )
        };
        let track = ("leisure", "track");
        let ring = ("type", "multipolygon");
        assert_eq!(red(&[track, ring, ("sport", "horse_racing")]), (0, 0));
        let (lane, infield) = red(&[track, ring, ("sport", "running")]);
        assert!(lane > 300, "{lane} red blocks in the lanes");
        assert_eq!(infield, 0, "the infield keeps its lawn");
    }

    #[test]
    fn a_running_track_drawn_as_a_line_keeps_its_infield() {
        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let args = Args::parse_from(["arnis", "--bbox", "1,2,3,4"]);
        let red = |way: &ProcessedWay| {
            let mut editor = test_editor(&xzbbox);
            for x in 0..100 {
                for z in 0..100 {
                    editor.set_block(GRASS_BLOCK, x, 0, z, None, None);
                }
            }
            let bridges = no_bridges(&editor);
            generate_leisure(
                &mut editor,
                way,
                &args,
                &FloodFillCache::new(),
                &BuildingFootprintBitmap::new_empty(),
                &bridges,
                &CoordinateBitmap::new_empty(),
                &[],
            );
            (
                count_blocks(&editor, 8..14, 20..80, 0, &[RED_TERRACOTTA]),
                count_blocks(&editor, 20..80, 20..80, 0, &[RED_TERRACOTTA]),
            )
        };
        let track = ("leisure", "track");
        let sport = ("sport", "athletics");
        let (lanes, infield) = red(&rect_way(1, 10, 10, 89, 89, &[track, sport]));
        assert!(lanes > 300, "{lanes} red blocks in the lanes");
        assert_eq!(infield, 0, "the infield keeps its lawn");
        // An outline of the paved ground is filled.
        let (_, filled) = red(&rect_way(
            2,
            10,
            10,
            89,
            89,
            &[track, sport, ("area", "yes")],
        ));
        assert_eq!(filled, 3600);
        let (_, straight) = red(&rect_way(3, 10, 40, 89, 48, &[track, sport]));
        assert!(straight > 400, "{straight} red blocks on the sprint track");
    }

    #[test]
    fn a_marina_floods_only_the_sea_side_of_the_coastline() {
        let (north, south) = marina_water_on_a_lawn(&[coast_at_30()]);
        assert!(north > 1000, "{north} water columns in the basin");
        assert_eq!(south, 0, "the land beside the basin stays dry");
    }

    #[test]
    fn a_marina_no_coastline_reaches_is_water() {
        let (north, south) = marina_water_on_a_lawn(&[]);
        assert!(north > 1000 && south > 800, "{north} and {south}");
    }

    #[test]
    fn rubber_playgrounds_keep_their_surface_but_splash_pads_get_no_dry_playsets() {
        let bounds = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        let args = Args::parse_from(["arnis", "--bbox", "1,2,3,4"]);
        for extra in [
            ("layer", "3"),
            ("indoor", "yes"),
            ("level", "1"),
            ("location", "roof"),
            ("playground", "splash_pad"),
        ] {
            let mut editor = test_editor(&bounds);
            let way = rect_way(
                1,
                10,
                10,
                20,
                20,
                &[("leisure", "playground"), ("surface", "rubber"), extra],
            );
            let fills = FloodFillCache::precompute(&[ProcessedElement::Way(way.clone())], None);
            let mask = CoordinateBitmap::new_empty();
            generate_leisure(
                &mut editor,
                &way,
                &args,
                &fills,
                &mask,
                &BridgeSurfaceMap::empty(),
                &mask,
                &[],
            );
            let mut built = false;
            for x in 11..20 {
                for z in 11..20 {
                    assert_eq!(
                        editor.check_for_block(x, 0, z, Some(&[RED_TERRACOTTA])),
                        matches!(extra.0, "layer" | "playground"),
                        "{extra:?}"
                    );
                    built |= editor
                        .get_block_absolute(x, editor.get_absolute_y(x, 1, z), z)
                        .is_some();
                }
            }
            assert_eq!(built, extra.0 == "layer", "{extra:?}");
        }
    }

    #[test]
    fn a_grass_pitch_keeps_its_grass_inside_a_track_or_dry_ground() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 100, 100).unwrap();
        let args = Args::parse_from(["arnis", "--bbox", "1,2,3,4"].iter());
        for (outer, surface) in [
            (
                // Arnis-DK: without `area` it is the line round its infield, a band of lanes.
                &[
                    ("leisure", "track"),
                    ("sport", "running"),
                    ("area", "yes"),
                ][..],
                RED_TERRACOTTA,
            ),
            (
                &[("leisure", "recreation_ground"), ("surface", "sand")],
                SAND,
            ),
        ] {
            for pitch in [
                &[("leisure", "pitch"), ("sport", "soccer")][..],
                &[("leisure", "pitch"), ("surface", "grass")],
            ] {
                let pitch = rect_way(1, 30, 30, 70, 60, pitch);
                let outer = rect_way(2, 10, 10, 90, 90, outer);
                let elements = [
                    ProcessedElement::Way(pitch.clone()),
                    ProcessedElement::Way(outer.clone()),
                ];
                let fills = FloodFillCache::precompute(&elements, None);
                let mut editor = test_editor(&xzbbox);
                let none = CoordinateBitmap::new(&xzbbox);
                for way in [&pitch, &outer] {
                    generate_leisure(
                        &mut editor,
                        way,
                        &args,
                        &fills,
                        &none,
                        &BridgeSurfaceMap::empty(),
                        &none,
                        &[],
                    );
                }
                assert!(editor.check_for_block(33, 0, 33, Some(&[GRASS_BLOCK, MOSS_BLOCK])));
                assert!(editor.check_for_block(15, 0, 15, Some(&[surface])));
            }
        }
    }
}
