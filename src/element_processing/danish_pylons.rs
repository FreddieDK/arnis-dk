//! Arnis-DK: the cable towers of the big Danish bridges, which `bridge_supports` would draw
//! solid or tied by many struts: portals of two legs under cross beams, as the East Bridge's,
//! and diamonds, as those at Farø.

use crate::block_definitions::Block;
use crate::element_processing::bridge_supports::bridge_support_block;
use crate::world_editor::WorldEditor;
use std::collections::HashMap;

/// Arnis-DK: a cable tower this tall (metres) mapped as one long, narrow outline stands
/// as a portal, two legs under cross beams, as the East Bridge's do. Filled in, the outline
/// was one wall 47 m wide that the road ran into.
const PORTAL_MIN_M: f64 = 40.0;
/// The outline is at least this many times as long across the bridge as along it.
const PORTAL_MIN_ASPECT: f64 = 2.5;
/// Each leg takes this share of the outline's length.
const PORTAL_LEG_SHARE: f64 = 0.2;
/// A cross beam is this share of the tower's height deep.
const PORTAL_BEAM_SHARE: f64 = 0.035;
/// The lower cross beam's middle, as a share of the height; the upper one tops the tower.
const PORTAL_LOWER_BEAM_AT: f64 = 0.56;
/// Arnis-DK: a diamond pylon's legs are this many blocks either side of their middle line.
const DIAMOND_LEG_HALF: f64 = 1.0;
/// Its single shaft at the top, where the legs have met, is this many blocks either side.
const DIAMOND_SHAFT_HALF: f64 = 1.5;
/// The shaft's share of the pylon's height.
const DIAMOND_SHAFT_SHARE: f64 = 0.2;
/// How far apart the legs stand at the foundation, as a share of how far at the deck.
const DIAMOND_FOOT_SHARE: f64 = 0.35;
/// Where the deck passes, as a share of the height, where no deck height is measured.
const DIAMOND_WIDEST_AT: f64 = 0.3;

/// Whether a support is a tower that cables or a portal frame carry, not a pier.
fn is_tower_support(tags: &HashMap<String, String>) -> bool {
    matches!(
        tags.get("bridge:support").map(String::as_str),
        Some("pylon" | "tower")
    ) || (tags.get("man_made").map(String::as_str) == Some("tower")
        && tags.get("tower:type").map(String::as_str) == Some("bridge"))
}

/// For a portal outline, which cells are legs, in `cells` order; `None` for one that is
/// too small or not long and narrow enough. The legs stand at the two ends of the
/// outline's long axis, found from how its cells spread.
fn portal_legs(cells: &[(i32, i32)]) -> Option<Vec<bool>> {
    let (along, lo, hi) = outline_long_axis(cells)?;
    let leg = (PORTAL_LEG_SHARE * (hi - lo + 1.0)).round().max(2.0);
    Some(
        along
            .iter()
            .map(|&u| u < lo + leg - 0.5 || u > hi - leg + 0.5)
            .collect(),
    )
}

/// Arnis-DK: for a long, narrow outline, each cell's place along its long axis, in `cells`
/// order, and the lowest and highest; `None` for one too small or not narrow enough.
fn outline_long_axis(cells: &[(i32, i32)]) -> Option<(Vec<f64>, f64, f64)> {
    if cells.len() < 20 {
        return None;
    }
    let n = cells.len() as f64;
    let (mx, mz) = cells.iter().fold((0.0, 0.0), |(a, b), &(x, z)| {
        (a + f64::from(x) / n, b + f64::from(z) / n)
    });
    let (mut sxx, mut szz, mut sxz) = (0.0, 0.0, 0.0);
    for &(x, z) in cells {
        let (dx, dz) = (f64::from(x) - mx, f64::from(z) - mz);
        sxx += dx * dx;
        szz += dz * dz;
        sxz += dx * dz;
    }
    let angle = 0.5 * (2.0 * sxz).atan2(sxx - szz);
    let (c, s) = (angle.cos(), angle.sin());
    let along: Vec<f64> = cells
        .iter()
        .map(|&(x, z)| (f64::from(x) - mx) * c + (f64::from(z) - mz) * s)
        .collect();
    let across: Vec<f64> = cells
        .iter()
        .map(|&(x, z)| -(f64::from(x) - mx) * s + (f64::from(z) - mz) * c)
        .collect();
    let span = |v: &[f64]| {
        let (lo, hi) = v
            .iter()
            .fold((f64::MAX, f64::MIN), |(lo, hi), &u| (lo.min(u), hi.max(u)));
        (lo, hi, hi - lo + 1.0)
    };
    let (lo, hi, long) = span(&along);
    let (_, _, short) = span(&across);
    if long < PORTAL_MIN_ASPECT * short {
        return None;
    }
    Some((along, lo, hi))
}

/// Arnis-DK: a diamond pylon (`danish_landmarks::PYLON_SHAPE_TAG`), as Farøbroen's are: its
/// legs stand at the ends of its outline where the deck passes between them, lean in towards
/// the foundation below and meet in one shaft at the top, which the stays hang from. Returns
/// false, drawing nothing, for an outline that is not long and narrow.
fn generate_diamond_pylon(
    editor: &mut WorldEditor,
    cells: &[(i32, i32)],
    base_y: i32,
    top: i32,
    grounded: bool,
    block: Block,
) -> bool {
    let Some((along, lo, hi)) = outline_long_axis(cells) else {
        return false;
    };
    let height = f64::from(top - base_y);
    let mid = (lo + hi) / 2.0;
    let half = (hi - lo) / 2.0 - DIAMOND_LEG_HALF;
    // The legs are widest where the deck passes; its height is measured where the map has it.
    let deck = cells
        .iter()
        .filter_map(|&(x, z)| editor.measured_deck(x, z))
        .filter(|&d| d > base_y + 3 && d < top - 10)
        .max()
        .unwrap_or(base_y + (DIAMOND_WIDEST_AT * height).round() as i32);
    let join = top - (DIAMOND_SHAFT_SHARE * height).round() as i32;
    let foot = DIAMOND_FOOT_SHARE * half;
    let offset = |y: i32| -> f64 {
        if y <= deck {
            let t = f64::from(y - base_y) / f64::from((deck - base_y).max(1));
            foot + (half - foot) * t.clamp(0.0, 1.0)
        } else if y < join {
            half * f64::from(join - y) / f64::from((join - deck).max(1))
        } else {
            0.0
        }
    };
    for (i, &(x, z)) in cells.iter().enumerate() {
        let u = (along[i] - mid).abs();
        let bottom = if grounded {
            (editor.get_ground_level(x, z) + 1).min(base_y + 1)
        } else {
            base_y + 1
        };
        for y in bottom..=top {
            let shaft = y >= join && u <= DIAMOND_SHAFT_HALF;
            if shaft || (u - offset(y.max(base_y))).abs() <= DIAMOND_LEG_HALF {
                editor.set_block_absolute(block, x, y, z, None, None);
            }
        }
        if grounded && (u - offset(base_y)).abs() <= DIAMOND_LEG_HALF {
            editor.register_support_column(x, z, block);
        }
    }
    true
}

/// Draws a tall cable tower mapped as one long, narrow outline as a diamond
/// (`danish_landmarks::diamond_pylon`) or a portal (`portal_legs`), from `base_y` up or,
/// `grounded`, from the terrain and in water on to the bed. Returns false, drawing nothing,
/// for any other support, which `bridge_supports::generate` draws.
pub(crate) fn generate(
    editor: &mut WorldEditor,
    tags: &HashMap<String, String>,
    cells: &[(i32, i32)],
    base_y: i32,
    height: i32,
    grounded: bool,
    scale: f64,
) -> bool {
    if f64::from(height) < PORTAL_MIN_M * scale {
        return false;
    }
    let block = bridge_support_block(tags);
    let top = base_y + height.max(1);
    if crate::danish_landmarks::diamond_pylon(tags)
        && generate_diamond_pylon(editor, cells, base_y, top, grounded, block)
    {
        return true;
    }
    let Some(legs) = is_tower_support(tags).then(|| portal_legs(cells)).flatten() else {
        return false;
    };
    let beam = (PORTAL_BEAM_SHARE * f64::from(height)).round().max(2.0) as i32;
    let lower = base_y + (PORTAL_LOWER_BEAM_AT * f64::from(height)).round() as i32;
    let in_beam = |y: i32| y > top - beam || (y > lower - (beam + 1) / 2 && y <= lower + beam / 2);
    for (&(x, z), &leg) in cells.iter().zip(&legs) {
        let bottom = if grounded {
            (editor.get_ground_level(x, z) + 1).min(base_y + 1)
        } else {
            base_y + 1
        };
        for y in bottom..=top {
            if leg || in_beam(y) {
                editor.set_block_absolute(block, x, y, z, None, None);
            }
        }
        if grounded && leg {
            editor.register_support_column(x, z, block);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tall_cable_tower_mapped_as_one_long_outline_is_a_portal() {
        // 47 by 16 m, as each of the East Bridge's towers is mapped.
        let cells: Vec<(i32, i32)> = (0..47).flat_map(|x| (0..16).map(move |z| (x, z))).collect();
        let legs = portal_legs(&cells).expect("a portal");
        let leg = |x: i32, z: i32| legs[cells.iter().position(|&c| c == (x, z)).unwrap()];
        assert!(leg(0, 8) && leg(8, 8) && leg(38, 8) && leg(46, 8));
        assert!(!leg(9, 8) && !leg(23, 8) && !leg(37, 8));
        // A square tower stays solid.
        let square: Vec<(i32, i32)> = (0..16).flat_map(|x| (0..16).map(move |z| (x, z))).collect();
        assert!(portal_legs(&square).is_none());
        let tower = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|&(k, v)| (k.to_string(), v.to_string()))
                .collect::<HashMap<_, _>>()
        };
        assert!(is_tower_support(&tower(&[("bridge:support", "pylon")])));
        assert!(!is_tower_support(&tower(&[("bridge:support", "pier")])));
    }
}
