//! Reclassify ESA built-up cells under OSM bridges to the nearest non-bridge
//! class via BFS, preferring water so river-bridge footprints become LC_WATER.
//!
//! This runs after the elevation grid was leveled, so water only reaches cells close
//! to the surface it descends from, and those are sunk onto it. Anything higher, such
//! as a dam crest carrying a bridge road, takes a land class instead.
use std::collections::hash_map::Entry;
use std::collections::{HashMap, VecDeque};

use crate::bresenham::bresenham_line;
use crate::coordinate_system::cartesian::XZBBox;
use crate::element_processing::bridges::is_bridge_way;
use crate::element_processing::highways::highway_block_range;
use crate::land_cover::osm_land_override::{
    band_cells, mapped_water_areas, paved_squares, GridMap,
};
use crate::land_cover::{
    compute_water_distance, InlandWater, LandCoverData, LC_BUILT_UP, LC_WATER,
};
use crate::osm_parser::{ProcessedElement, ProcessedWay};

const MAX_BFS_RINGS: usize = 64;
/// How far above the water a bridge cell may sit and still become water. Decks are
/// already smoothed and pulled down before this runs; a dam crest is far higher.
const WATER_HEIGHT_TOLERANCE_BLOCKS: f32 = 6.0;
const DEFAULT_RAIL_HALF_WIDTH: i32 = 1;
const DEFAULT_GENERIC_HALF_WIDTH: i32 = 1;
// Margin past highway_block_range to cover deck + parapets, not just the lane centreline.
const BRIDGE_STAMP_MARGIN_CELLS: i32 = 8;
const NEIGHBOURS: [(i32, i32); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];
/// Arnis-DK: how far past a bridge's stamp the water either side of it is looked for, in
/// cells: as far as the coastal pull-down leaves a bank beside the deck (25 m).
const DECK_PROBE_CELLS: f64 = 25.0;
/// Cells of water in a row that are open water beside a deck, not a patch under it.
const OPEN_WATER_CELLS: i32 = 3;

pub fn apply_bridge_land_cover_repair(
    land_cover: &mut LandCoverData,
    heights: &mut [Vec<f32>],
    world_width: usize,
    world_height: usize,
    elements: &[ProcessedElement],
    xzbbox: &XZBBox,
    scale: f64,
    decks: &mut HashMap<usize, f32>,
) {
    let width = land_cover.width;
    let height = land_cover.height;
    if width < 2 || height < 2 || world_width < 2 || world_height < 2 {
        return;
    }
    if heights.len() < height || heights.iter().take(height).any(|r| r.len() < width) {
        return;
    }
    if !elements
        .iter()
        .any(|e| matches!(e, ProcessedElement::Way(w) if is_bridge_way(w)))
    {
        return;
    }

    let scale_to_grid_x = (width as f64 - 1.0) / (world_width as f64 - 1.0);
    let scale_to_grid_z = (height as f64 - 1.0) / (world_height as f64 - 1.0);
    let min_x = xzbbox.min_x();
    let min_z = xzbbox.min_z();

    let map = GridMap {
        min_x,
        min_z,
        sx: scale_to_grid_x,
        sz: scale_to_grid_z,
        width,
        height,
        ox: 0.0,
        oz: 0.0,
    };
    // A square a bridge lands on keeps its paving, and passes water on to mapped rivers only.
    // `area:highway` and car parks get no such care: they are often drawn on the deck itself.
    let band = band_cells(land_cover.cells_per_meter);
    let squares = paved_squares(elements, &map, xzbbox, scale, band)
        .map(|s| (s, mapped_water_areas(elements, &map, xzbbox)));
    let on_square = |i: usize| squares.as_ref().is_some_and(|(s, _)| get_bit(s, i));
    let in_river = |i: usize| squares.as_ref().is_some_and(|(_, r)| get_bit(r, i));

    let n = width * height;
    let mut bridge_mask: Vec<u64> = vec![0; n.div_ceil(64)];
    let mut bridge_indices: Vec<u32> = Vec::new();
    // Each stamped stretch of a bridge, with its stamp's reach, for `sink_decks_over_water`.
    let mut stretches: Vec<((i32, i32), (i32, i32), i32)> = Vec::new();

    for elem in elements {
        let ProcessedElement::Way(way) = elem else {
            continue;
        };
        if !is_bridge_way(way) || way.nodes.len() < 2 {
            continue;
        }

        let block_range_world = bridge_block_range_world(way, scale) + BRIDGE_STAMP_MARGIN_CELLS;
        let range_x = ((block_range_world as f64 * scale_to_grid_x).ceil() as i32).max(1);
        let range_z = ((block_range_world as f64 * scale_to_grid_z).ceil() as i32).max(1);

        let mut prev: Option<(i32, i32)> = None;
        for node in &way.nodes {
            let curr = world_to_grid(
                node.x - min_x,
                node.z - min_z,
                scale_to_grid_x,
                scale_to_grid_z,
            );
            if let Some((px, pz)) = prev {
                stretches.push(((px, pz), curr, range_x.max(range_z)));
                for (gx, _, gz) in bresenham_line(px, 0, pz, curr.0, 0, curr.1) {
                    stamp_square(
                        &mut bridge_mask,
                        &mut bridge_indices,
                        &land_cover.grid,
                        gx,
                        gz,
                        range_x,
                        range_z,
                        width,
                        height,
                    );
                }
            }
            prev = Some(curr);
        }
    }

    if bridge_indices.is_empty() {
        return;
    }
    let sunk = sink_decks_over_water(
        heights,
        &land_cover.grid,
        &mut bridge_mask,
        &mut bridge_indices,
        &stretches,
        (width, height),
        decks,
    );
    if sunk > 0 {
        eprintln!("Bridge decks over water: {sunk} cells of deck taken out of the terrain");
    }
    // Water may descend to a cell only from a surface it sits close to.
    let water_reachable = |idx: usize, level: f32| -> bool {
        let h = heights[idx / width][idx % width];
        !h.is_finite() || !level.is_finite() || h <= level + WATER_HEIGHT_TOLERANCE_BLOCKS
    };

    let width_i32 = width as i32;
    let height_i32 = height as i32;

    let mut assigned: HashMap<u32, u8> = HashMap::with_capacity(bridge_indices.len());
    // Surface Y a water assignment descends from (seed water cell's height).
    let mut water_level: HashMap<u32, f32> = HashMap::new();
    let mut current: VecDeque<(u32, u8, f32)> = VecDeque::new();
    // Pass 1: seed water-adjacent bridge cells first so water propagates first.
    for &b_idx in &bridge_indices {
        let bi = b_idx as usize;
        let x = (bi % width) as i32;
        let z = (bi / width) as i32;
        for (dx, dz) in NEIGHBOURS {
            let nx = x + dx;
            let nz = z + dz;
            if nx < 0 || nz < 0 || nx >= width_i32 || nz >= height_i32 {
                continue;
            }
            let nidx = nz as usize * width + nx as usize;
            if get_bit(&bridge_mask, nidx) {
                continue;
            }
            if land_cover.grid[nz as usize][nx as usize] == LC_WATER {
                let level = heights[nz as usize][nx as usize];
                if !water_reachable(bi, level) {
                    continue;
                }
                assigned.insert(b_idx, LC_WATER);
                water_level.insert(b_idx, level);
                current.push_back((b_idx, LC_WATER, level));
                break;
            }
        }
    }
    // Pass 2: fall back to the first non-water non-bridge neighbour.
    for &b_idx in &bridge_indices {
        if assigned.contains_key(&b_idx) {
            continue;
        }
        let bi = b_idx as usize;
        let x = (bi % width) as i32;
        let z = (bi / width) as i32;
        for (dx, dz) in NEIGHBOURS {
            let nx = x + dx;
            let nz = z + dz;
            if nx < 0 || nz < 0 || nx >= width_i32 || nz >= height_i32 {
                continue;
            }
            let nidx = nz as usize * width + nx as usize;
            if get_bit(&bridge_mask, nidx) {
                continue;
            }
            let cls = land_cover.grid[nz as usize][nx as usize];
            if cls == 0 || cls == LC_WATER {
                continue;
            }
            assigned.insert(b_idx, cls);
            current.push_back((b_idx, cls, f32::NAN));
            break;
        }
    }

    let mut next: VecDeque<(u32, u8, f32)> = VecDeque::new();
    let mut depth = 1usize;
    while !current.is_empty() && depth < MAX_BFS_RINGS {
        while let Some((idx, cls, level)) = current.pop_front() {
            let bi = idx as usize;
            let x = (bi % width) as i32;
            let z = (bi / width) as i32;
            for (dx, dz) in NEIGHBOURS {
                let nx = x + dx;
                let nz = z + dz;
                if nx < 0 || nz < 0 || nx >= width_i32 || nz >= height_i32 {
                    continue;
                }
                let nidx_usize = nz as usize * width + nx as usize;
                if !get_bit(&bridge_mask, nidx_usize) {
                    continue;
                }
                if cls == LC_WATER && !water_reachable(nidx_usize, level) {
                    continue;
                }
                let leaves_square = on_square(bi) && !on_square(nidx_usize);
                if cls == LC_WATER && leaves_square && !in_river(nidx_usize) {
                    continue;
                }
                let nidx = nidx_usize as u32;
                if let Entry::Vacant(e) = assigned.entry(nidx) {
                    e.insert(cls);
                    if cls == LC_WATER {
                        water_level.insert(nidx, level);
                    }
                    next.push_back((nidx, cls, level));
                }
            }
        }
        std::mem::swap(&mut current, &mut next);
        depth += 1;
    }

    let mut water_changed = false;
    let mut mutated = 0usize;
    let mut to_water = 0usize;
    let mut new_water: Vec<usize> = Vec::new();
    for &b_idx in &bridge_indices {
        let Some(&new_class) = assigned.get(&b_idx) else {
            continue;
        };
        let bi = b_idx as usize;
        let x = bi % width;
        let z = bi / width;
        let old_class = land_cover.grid[z][x];
        if new_class == old_class || on_square(bi) {
            continue;
        }
        land_cover.grid[z][x] = new_class;
        mutated += 1;
        if new_class == LC_WATER {
            to_water += 1;
            new_water.push(bi);
            // Sink the cell onto the surface it now belongs to (never raise).
            if let Some(&level) = water_level.get(&b_idx) {
                let h = &mut heights[z][x];
                if level.is_finite() && h.is_finite() && *h > level {
                    *h = level;
                }
            }
        }
        if (old_class == LC_WATER) != (new_class == LC_WATER) {
            water_changed = true;
        }
    }

    eprintln!(
        "Bridge LC repair: {} cells reclassified ({} to water)",
        mutated, to_water,
    );

    if water_changed {
        land_cover.water_distance = compute_water_distance(&land_cover.grid, width, height);
        land_cover.invalidate_water_blend_grid();
    }
    // The inland mark was spread before this; water under a bridge takes it from its banks' water.
    join_inland(&mut land_cover.inland_water, new_water, width);
}

/// Arnis-DK: takes out of the terrain a deck the elevation data measured as ground, where
/// water lies close by on both sides of it at one level. Sunk to that level, the cells under
/// it, the ridge the smoothing spread past it and the low bank it left along it become
/// water like those under a low deck. The East Bridge stood 70 m over the Great Belt on a
/// wall of stone. Each sunk deck cell's height goes into `decks`, so the bridge is built at
/// it. A dam carrying a road has wide banks or two water levels beside it and stays.
fn sink_decks_over_water(
    heights: &mut [Vec<f32>],
    grid: &[Vec<u8>],
    mask: &mut [u64],
    indices: &mut Vec<u32>,
    stretches: &[((i32, i32), (i32, i32), i32)],
    (width, height): (usize, usize),
    decks: &mut HashMap<usize, f32>,
) -> usize {
    const STEP: f64 = 0.25;
    let cell = |x: f64, z: f64| -> Option<usize> {
        let (x, z) = (x.round(), z.round());
        (x >= 0.0 && z >= 0.0 && x < width as f64 && z < height as f64)
            .then(|| z as usize * width + x as usize)
    };
    let mut sunk = 0;
    for &((x0, z0), (x1, z1), reach) in stretches {
        let (dx, dz) = (f64::from(x1 - x0), f64::from(z1 - z0));
        let len = dx.hypot(dz);
        if len < 1.0 {
            continue;
        }
        let (px, pz) = (-dz / len, dx / len);
        // The stamp only takes built-up cells, so water under the deck is no edge of it.
        let own = f64::from(reach);
        let is_water = |i: usize| grid[i / width][i % width] == LC_WATER;
        for (gx, _, gz) in bresenham_line(x0, 0, z0, x1, 0, z1) {
            let at = |t: f64| cell(f64::from(gx) + px * t, f64::from(gz) + pz * t);
            // On one side, the first open water past the stamp, and how far out it lies.
            let side = |sign: f64| {
                let mut t = own;
                while t <= own + DECK_PROBE_CELLS {
                    let idx = at(sign * t)?;
                    let open = (0..OPEN_WATER_CELLS)
                        .all(|k| at(sign * (t + f64::from(k))).is_some_and(is_water));
                    if open {
                        return Some((t, heights[idx / width][idx % width]));
                    }
                    t += STEP;
                }
                None
            };
            let (Some((t_left, h_left)), Some((t_right, h_right))) = (side(-1.0), side(1.0)) else {
                continue;
            };
            if !h_left.is_finite()
                || !h_right.is_finite()
                || (h_left - h_right).abs() > WATER_HEIGHT_TOLERANCE_BLOCKS
            {
                continue;
            }
            let level = h_left.max(h_right);
            let mut t = -t_left + STEP;
            while t < t_right {
                if let Some(i) = at(t) {
                    let h = heights[i / width][i % width];
                    if !is_water(i) && h.is_finite() && h > level {
                        if h > level + WATER_HEIGHT_TOLERANCE_BLOCKS {
                            decks.entry(i).or_insert(h);
                        }
                        heights[i / width][i % width] = level;
                        // Past the stamp, the cell joins it, to be reclassified with it.
                        if !get_bit(mask, i) {
                            mask[i >> 6] |= 1u64 << (i & 63);
                            indices.push(i as u32);
                        }
                        sunk += 1;
                    }
                }
                t += STEP;
            }
        }
    }
    sunk
}

/// Marks each of `cells` (flat grid indices) inland once it touches marked water.
fn join_inland(inland: &mut InlandWater, mut cells: Vec<usize>, width: usize) {
    loop {
        let before = cells.len();
        cells.retain(|&i| {
            let (x, z) = (i % width, i / width);
            let marked = [
                (x.wrapping_sub(1), z),
                (x + 1, z),
                (x, z.wrapping_sub(1)),
                (x, z + 1),
            ]
            .iter()
            .any(|&(nx, nz)| inland.get(nx, nz));
            if marked {
                inland.set(x, z);
            }
            !marked
        });
        if cells.len() == before {
            break;
        }
    }
}

fn bridge_block_range_world(way: &ProcessedWay, scale: f64) -> i32 {
    if let Some(highway_type) = way.tags.get("highway") {
        return highway_block_range(highway_type, &way.tags, scale);
    }
    if way.tags.contains_key("railway") {
        let tracks = way
            .tags
            .get("tracks")
            .and_then(|v| v.parse::<i32>().ok())
            .unwrap_or(1)
            .max(1);
        let raw = DEFAULT_RAIL_HALF_WIDTH + (tracks - 1).max(0);
        return scaled_block_range(raw, scale);
    }
    scaled_block_range(DEFAULT_GENERIC_HALF_WIDTH, scale)
}

fn scaled_block_range(raw: i32, scale: f64) -> i32 {
    if scale < 1.0 {
        (((raw as f64) * scale).floor() as i32).max(1)
    } else {
        raw
    }
}

fn world_to_grid(rel_x: i32, rel_z: i32, scale_x: f64, scale_z: f64) -> (i32, i32) {
    let gx = (rel_x.max(0) as f64 * scale_x).round() as i32;
    let gz = (rel_z.max(0) as f64 * scale_z).round() as i32;
    (gx, gz)
}

#[allow(clippy::too_many_arguments)]
fn stamp_square(
    mask: &mut [u64],
    bridge_indices: &mut Vec<u32>,
    grid: &[Vec<u8>],
    cx: i32,
    cz: i32,
    range_x: i32,
    range_z: i32,
    width: usize,
    height: usize,
) {
    let width_i32 = width as i32;
    let height_i32 = height as i32;
    let lo_x = (cx - range_x).max(0);
    let hi_x = (cx + range_x).min(width_i32 - 1);
    let lo_z = (cz - range_z).max(0);
    let hi_z = (cz + range_z).min(height_i32 - 1);
    if lo_x > hi_x || lo_z > hi_z {
        return;
    }
    for z in lo_z..=hi_z {
        let zu = z as usize;
        let row_start = zu * width;
        for x in lo_x..=hi_x {
            // Only stamp built-up cells; the margin must not clobber real water/forest.
            if grid[zu][x as usize] != LC_BUILT_UP {
                continue;
            }
            let idx = row_start + x as usize;
            let word = idx >> 6;
            let bit_mask = 1u64 << (idx & 63);
            if (mask[word] & bit_mask) == 0 {
                mask[word] |= bit_mask;
                bridge_indices.push(idx as u32);
            }
        }
    }
}

#[inline(always)]
fn get_bit(mask: &[u64], idx: usize) -> bool {
    (mask[idx >> 6] >> (idx & 63)) & 1 != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::land_cover::LC_GRASSLAND;

    #[test]
    fn water_under_a_bridge_joins_the_inland_mark() {
        let mut inland = InlandWater::new(8, 8);
        inland.set(0, 2);
        // A two-cell bridge shadow next to the river, and one cut off from it.
        join_inland(&mut inland, vec![2 * 8 + 2, 2 * 8 + 1, 6 * 8 + 6], 8);
        assert!(inland.get(1, 2) && inland.get(2, 2));
        assert!(!inland.get(6, 6));
    }

    /// A 60 x 60 grid with a bridge along z = 30 over a built-up strip at `deck` Y, between
    /// `north` and `south`, which reach from the strip to `bank` cells out.
    fn deck_over(
        deck: f32,
        north: (u8, f32),
        south: (u8, f32),
        bank: usize,
    ) -> (Vec<Vec<f32>>, Vec<Vec<u8>>, HashMap<usize, f32>, usize) {
        let n = 60;
        let mut heights = vec![vec![0.0f32; n]; n];
        let mut grid = vec![vec![LC_WATER; n]; n];
        for z in 0..n {
            for x in 0..n {
                let (class, h) = match z {
                    27..=33 => (LC_BUILT_UP, deck),
                    _ if z < 27 && z + bank >= 27 => (LC_GRASSLAND, north.1 + 2.0),
                    _ if z > 33 && z <= 33 + bank => (LC_GRASSLAND, south.1 + 2.0),
                    _ if z < 27 => north,
                    _ => south,
                };
                grid[z][x] = class;
                heights[z][x] = h;
            }
        }
        let mut mask = vec![0u64; (n * n).div_ceil(64)];
        let mut indices = Vec::new();
        for z in 27..=33 {
            for x in 0..n {
                let i = z * n + x;
                mask[i >> 6] |= 1u64 << (i & 63);
                indices.push(i as u32);
            }
        }
        let mut decks = HashMap::new();
        let sunk = sink_decks_over_water(
            &mut heights,
            &grid,
            &mut mask,
            &mut indices,
            &[((5, 30), (55, 30), 4)],
            (n, n),
            &mut decks,
        );
        (heights, grid, decks, sunk)
    }

    #[test]
    fn a_deck_measured_as_ground_over_the_sea_comes_out_of_the_terrain() {
        let water = (LC_WATER, -56.0);
        let (heights, _, decks, sunk) = deck_over(14.0, water, water, 3);
        assert!(sunk > 0);
        // The deck and the bank beside it lie at the water.
        assert_eq!(heights[30][30], -56.0);
        assert_eq!(heights[25][30], -56.0);
        // The bridge is built at the height measured.
        assert_eq!(decks.get(&(30 * 60 + 30)), Some(&14.0));
        assert!(
            !decks.contains_key(&(25 * 60 + 30)),
            "a low bank is no deck"
        );
    }

    #[test]
    fn a_dam_between_two_water_levels_stays() {
        let (heights, _, decks, sunk) = deck_over(14.0, (LC_WATER, 6.0), (LC_WATER, -6.0), 3);
        assert_eq!(sunk, 0);
        assert_eq!(heights[30][30], 14.0);
        assert!(decks.is_empty());
    }

    #[test]
    fn a_road_bridge_over_land_stays() {
        let land = (LC_GRASSLAND, 0.0);
        let (heights, _, _, sunk) = deck_over(8.0, land, land, 3);
        assert_eq!(sunk, 0);
        assert_eq!(heights[30][30], 8.0);
    }
}
